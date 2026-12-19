//! Live SRT sink integration coverage.
//!
//! # Receiver path
//!
//! This mirrors the RTMP receiver pattern in `stream.rs`: a real `ffmpeg`
//! listening on the destination and capturing what the sink publishes, then
//! `ffprobe` over the captured file. The differences are the transport and the
//! container: SRT rides on UDP, so "the receiver is ready" is observed as a
//! bound socket in `/proc/net/udp` (UDP has no listen state), the receiver is
//! started as `ffmpeg -listen 1 -i srt://127.0.0.1:PORT?mode=caller` so it
//! accepts one caller connection, and the sink muxes `-f mpegts`, so the
//! capture is an MPEG-TS file whose fixed-size packets begin with the 0x47
//! sync byte rather than an FLV header.
//!
//! The sink's own child connects out in default caller mode with the stream id
//! carried in its `?streamid=` parameter; the receiver ignores admission ids
//! by default and accepts the single caller that arrives.
//!
//! Like every ffmpeg-dependent test in this crate, these cases skip silently
//! when `ffmpeg` or `ffprobe` is unavailable, unless `FM_REQUIRE_FFMPEG=1`
//! turns the absence into a hard failure.

use std::net::{Ipv4Addr, TcpListener};
use std::num::NonZeroU128;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use fm_codec_ffmpeg::stream::SrtOptions;
use fm_codec_ffmpeg::stream::{
    CleanupStatus, DestinationKind, PairedFrame, RecordFormat, StopOutcome, StreamConfig,
    StreamDestination, StreamLimits, Streamer,
};
use fm_frame::{
    AudioBlock, ChannelLayout, ClockDomainId, MediaTimestamp, MediaTiming, NormalizedDuration,
    NormalizedTimestamp, OriginalTimestamp, SampleRate, SequenceNumber, TimeBase,
};
use fm_types::FrameRate;
use fm_types::network_stream::StreamMode;
use tempfile::tempdir;

const FPS: u64 = 30;
const FRAME_PERIOD: Duration = Duration::from_nanos(1_000_000_000 / FPS);
const SAMPLES_PER_FRAME: u64 = 1_600;
const FIRST_SEQUENCE: u64 = 100;
/// MPEG-TS packets are fixed size; a real capture starts inside one.
const TS_PACKET_BYTES: usize = 188;

static SERIAL: Mutex<()> = Mutex::new(());

/// `FFmpeg` children are CPU heavy on a 4-core box; run one scenario at a time.
fn serialize() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn tools_available() -> bool {
    let available = ["ffmpeg", "ffprobe"].iter().all(|tool| {
        Command::new(tool)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    });
    assert!(
        available || std::env::var("FM_REQUIRE_FFMPEG").as_deref() != Ok("1"),
        "FM_REQUIRE_FFMPEG=1 but ffmpeg or ffprobe is unavailable"
    );
    available
}

fn format(width: u32, height: u32) -> RecordFormat {
    RecordFormat::new(
        width,
        height,
        FrameRate::new(u32::try_from(FPS).unwrap(), 1).unwrap(),
        SampleRate::new(48_000).unwrap(),
        ChannelLayout::stereo(),
        SequenceNumber::new(FIRST_SEQUENCE),
    )
    .unwrap()
}

fn frame(format: &RecordFormat, offset: u64) -> PairedFrame {
    let sequence = SequenceNumber::new(format.first_sequence().get() + offset);
    let start_sample = sequence.get() * SAMPLES_PER_FRAME;
    let start_nanos = sequence.get() * 1_000_000_000 / FPS;
    let end_nanos = (sequence.get() + 1) * 1_000_000_000 / FPS;
    let timing = MediaTiming::new(
        OriginalTimestamp::new(
            MediaTimestamp::new(i64::try_from(start_sample).unwrap()),
            TimeBase::new(1, 48_000).unwrap(),
        ),
        NormalizedTimestamp::from_nanos(i64::try_from(start_nanos).unwrap()),
        NormalizedDuration::from_nanos(end_nanos - start_nanos).unwrap(),
        ClockDomainId::new(NonZeroU128::new(7).unwrap()),
        sequence,
    )
    .unwrap();
    // A per-frame sawtooth and moving picture detail, exactly as in the RTMP
    // end-to-end tests: silence and a static picture would both let the
    // encoder emit near-empty frames and hide a stream carrying nothing.
    let tone = (0..SAMPLES_PER_FRAME)
        .map(|index| {
            let step = (index + offset * 37) % 400;
            f32::from(u16::try_from(step).unwrap()) / 200.0 - 1.0
        })
        .collect::<Vec<_>>();
    let audio = AudioBlock::new(
        timing,
        format.sample_rate(),
        format.channel_layout().clone(),
        vec![tone.clone(), tone],
    )
    .unwrap();
    let width = usize::try_from(format.dimensions().width()).unwrap();
    let mut rgba = vec![0_u8; format.rgba_bytes_per_frame()];
    for (row, line) in rgba.chunks_exact_mut(width * 4).enumerate() {
        let base = u8::try_from((row + usize::try_from(offset).unwrap() * 11) % 255).unwrap();
        for (column, pixel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel.copy_from_slice(&[
                base,
                u8::try_from(column % 251).unwrap(),
                u8::try_from((offset * 3) % 255).unwrap(),
                255,
            ]);
        }
    }
    PairedFrame::new(format, sequence, rgba, audio).unwrap()
}

fn unique_key(label: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("fmsrt_{label}_{}_{nanos}", std::process::id())
}

fn free_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

fn srt_destination(port: u16, key: &str) -> StreamDestination {
    StreamDestination::parse(&format!("srt://127.0.0.1:{port}?streamid={key}")).unwrap()
}

/// Waits until something has bound the UDP port the receiver will listen on.
/// SRT is UDP, so `/proc/net/tcp` does not apply and there is no listen state
/// to look for: a bound entry of any state proves the receiver created its
/// socket. Without `/proc` this falls back to a fixed settle window.
fn wait_for_udp_bind(port: u16, deadline: Instant) -> bool {
    let suffix = format!(":{port:04X}");
    loop {
        let Some(table) = std::fs::read_to_string("/proc/net/udp").ok() else {
            thread::sleep(Duration::from_millis(750));
            return true;
        };
        let bound = table.lines().skip(1).any(|line| {
            let columns = line.split_whitespace().collect::<Vec<_>>();
            columns.len() > 1 && columns[1].ends_with(&suffix)
        });
        if bound {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// True while any process is still running our publisher command line: one
/// whose output URL is exactly the destination on `port` (the stream id
/// travels in its stdin preset, never in argv). The `rawvideo` term
/// distinguishes the sink's own child from the test receiver, whose URL
/// carries `?mode=listener`. A reparented orphan is still found.
fn publisher_alive(port: u16) -> bool {
    !publisher_argv(port).is_empty()
}

fn spawn_srt_receiver(port: u16, output: &Path) -> Child {
    // `?mode=listener` binds the UDP port on every ffmpeg SRT build; the
    // generic `-listen 1` input option does not on ffmpeg 6.1, where it
    // blocks before the listener socket exists. A caller (`mode=caller`) is
    // the default for our publisher and needs no query parameter.
    Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(format!("srt://127.0.0.1:{port}?mode=listener"))
        .args(["-c", "copy", "-y"])
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn reap(child: &mut Child, deadline: Instant) {
    loop {
        if child.try_wait().unwrap().is_some() {
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn probe(path: &Path) -> serde_json::Value {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_frames",
            "-count_packets",
            "-show_streams",
            "-show_format",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn stream_of<'a>(probe: &'a serde_json::Value, kind: &str) -> &'a serde_json::Value {
    probe["streams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stream| stream["codec_type"] == kind)
        .unwrap_or_else(|| panic!("no {kind} stream in {probe}"))
}

fn counted(stream: &serde_json::Value, field: &str) -> f64 {
    stream[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} missing: {stream}"))
        .parse::<f64>()
        .unwrap()
}

/// Runs a wall-clock-paced producer, the way a render thread actually behaves:
/// the sequence number is derived from elapsed time, so falling behind skips
/// ahead rather than stretching the timeline.
fn produce(streamer: &mut Streamer, format: &RecordFormat, frames: u64) {
    let started = Instant::now();
    let mut next = 0_u64;
    while next < frames {
        let target = started + FRAME_PERIOD * u32::try_from(next).unwrap();
        let now = Instant::now();
        if target > now {
            thread::sleep(target - now);
        }
        let elapsed = u64::try_from(started.elapsed().as_nanos() / FRAME_PERIOD.as_nanos())
            .unwrap_or(u64::MAX);
        let offset = elapsed.max(next);
        next = offset + 1;
        // A live render thread never retries: a refused frame is simply gone.
        let _ = streamer.enqueue(frame(format, offset));
    }
}

#[test]
fn live_srt_stream_reaches_a_real_listener_as_nonempty_mpegts() {
    let _guard = serialize();
    if !tools_available() {
        return;
    }
    let directory = tempdir().unwrap();
    let captured_path = directory.path().join("received.ts");
    let key = unique_key("e2e");
    let port = free_port();
    let mut receiver = spawn_srt_receiver(port, &captured_path);
    assert!(
        wait_for_udp_bind(port, Instant::now() + Duration::from_secs(10)),
        "SRT receiver never bound its UDP port"
    );

    let format = format(1280, 720);
    let config = StreamConfig::new(format.clone(), srt_destination(port, &key));
    assert_eq!(config.destination.kind(), DestinationKind::Srt);
    let mut streamer = match Streamer::start(config) {
        Ok(streamer) => streamer,
        Err(error) => {
            let _ = receiver.kill();
            let _ = receiver.wait();
            panic!("sink never started: {error:?}");
        }
    };
    assert_eq!(
        streamer.destination(),
        format!("srt://127.0.0.1:{port}?streamid=****")
    );
    assert!(publisher_alive(port), "no publisher child is running");
    // The stream id never reaches argv (world-readable in /proc).
    for cmdline in publisher_argv(port) {
        assert!(
            !cmdline.contains(&key),
            "argv leaks the stream id: {cmdline}"
        );
    }

    produce(&mut streamer, &format, 120);
    let live = streamer.telemetry();
    assert!(live.connected, "{live:?}");
    assert!(
        live.media_drift < Duration::from_secs(1),
        "the sink fell behind wall clock while streaming: {live:?}"
    );

    let report = streamer.stop();
    assert_eq!(report.outcome, StopOutcome::Clean, "{report:?}");
    assert_eq!(report.exit_status, Some(0), "{report:?}");
    assert_eq!(report.cleanup, CleanupStatus::Complete, "{report:?}");
    assert_eq!(report.telemetry.failure, None, "{report:?}");
    assert!(report.telemetry.connected, "{report:?}");
    assert!(report.telemetry.muxed_bytes > 0, "{report:?}");
    assert!(
        report.telemetry.peak_outstanding_pairs <= StreamLimits::default().max_outstanding_pairs,
        "{report:?}"
    );

    reap(&mut receiver, Instant::now() + Duration::from_secs(20));
    let bytes = std::fs::read(&captured_path).unwrap();
    assert!(
        bytes.len() > 64 * 1024,
        "receiver captured only {} bytes",
        bytes.len()
    );
    // MPEG-TS, not FLV: the capture begins with packet-aligned sync bytes.
    assert_eq!(
        bytes[0], 0x47,
        "capture does not begin with an MPEG-TS sync byte"
    );
    assert_eq!(
        bytes[TS_PACKET_BYTES], 0x47,
        "capture is not packet-aligned MPEG-TS"
    );

    let probed = probe(&captured_path);
    let video = stream_of(&probed, "video");
    let audio = stream_of(&probed, "audio");
    assert_eq!(video["codec_name"], "h264");
    assert_eq!(video["width"], 1280);
    assert_eq!(video["height"], 720);
    assert_eq!(video["pix_fmt"], "yuv420p");
    assert_eq!(audio["codec_name"], "aac");
    assert_eq!(audio["sample_rate"], "48000");
    assert_eq!(audio["channels"], 2);
    assert!(
        probed["format"]["format_name"]
            .as_str()
            .is_some_and(|name| name.contains("mpegts")),
        "captured container is not MPEG-TS: {:?}",
        probed["format"]["format_name"]
    );
    // Non-empty media: real decodable frames and packets reached the receiver,
    // not merely connection teardown with empty containers.
    assert!(
        counted(video, "nb_read_frames") > 0.0,
        "no video frames were captured: {probed}"
    );
    assert!(
        counted(audio, "nb_read_packets") > 0.0,
        "no audio packets were captured: {probed}"
    );
    assert!(!publisher_alive(port), "an ffmpeg publisher survived stop");
}

/// Protocol 2.195: an SRT listener destination binds the authored port and
/// waits for a real caller to connect and pull the same MPEG-TS stream. The
/// sink's child carries `-mode listener` and still keeps the stream id out of
/// argv.
#[test]
fn live_srt_listener_destination_accepts_a_real_caller_as_mpegts() {
    let _guard = serialize();
    if !tools_available() {
        return;
    }
    let directory = tempdir().unwrap();
    let captured_path = directory.path().join("listener-received.ts");
    let key = unique_key("listen");
    let port = free_port();
    let format = format(320, 180);
    let mut config = StreamConfig::new(format.clone(), srt_destination(port, &key));
    config.srt = Some(
        SrtOptions::new(120, None)
            .unwrap()
            .with_mode(StreamMode::Listener),
    );
    let mut streamer = match Streamer::start(config) {
        Ok(streamer) => streamer,
        Err(error) => panic!("listener sink never started: {error:?}"),
    };
    // FFmpeg opens the listener destination only after its raw inputs have
    // filled their initial probe, so pump a short burst before waiting for
    // the UDP bind.
    let started = Instant::now();
    let mut next = 0_u64;
    let mut pump = |streamer: &mut Streamer, until: u64| {
        while next < until {
            let target = started + FRAME_PERIOD * u32::try_from(next).unwrap();
            let now = Instant::now();
            if target > now {
                thread::sleep(target - now);
            }
            let elapsed = u64::try_from(started.elapsed().as_nanos() / FRAME_PERIOD.as_nanos())
                .unwrap_or(u64::MAX);
            let offset = elapsed.max(next);
            next = offset + 1;
            let _ = streamer.enqueue(frame(&format, offset));
        }
    };
    pump(&mut streamer, 25);
    assert!(
        wait_for_udp_bind(port, Instant::now() + Duration::from_secs(10)),
        "the SRT listener destination never bound its UDP port"
    );
    let argv = publisher_argv(port);
    for cmdline in &argv {
        assert!(cmdline.contains("-mode listener"), "{cmdline}");
        assert!(
            !cmdline.contains(&key),
            "argv leaks the stream id: {cmdline}"
        );
        assert!(!cmdline.contains("-streamid"), "{cmdline}");
    }
    // The receiver calls into the destination's listening port.
    let mut receiver = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(format!("srt://127.0.0.1:{port}?streamid={key}"))
        .args(["-c", "copy", "-y"])
        .arg(&captured_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Give the caller a moment to complete the SRT induction handshake.
    thread::sleep(Duration::from_millis(500));
    pump(&mut streamer, 91);
    let live = streamer.telemetry();
    assert!(live.connected, "{live:?}");
    assert!(live.muxed_bytes > 0, "{live:?}");
    let report = streamer.stop();
    assert_eq!(report.outcome, StopOutcome::Clean, "{report:?}");
    assert_eq!(report.telemetry.failure, None, "{report:?}");
    reap(&mut receiver, Instant::now() + Duration::from_secs(20));
    let bytes = std::fs::read(&captured_path).unwrap_or_default();
    assert!(
        bytes.len() > 16 * 1024 && bytes[0] == 0x47,
        "the listener destination delivered only {} bytes",
        bytes.len()
    );
    let probed = probe(&captured_path);
    assert_eq!(stream_of(&probed, "video")["codec_name"], "h264");
    assert_eq!(stream_of(&probed, "audio")["codec_name"], "aac");
    assert!(!publisher_alive(port), "an ffmpeg publisher survived stop");
}

/// The argv of every running publisher child on `port` (see
/// [`publisher_alive`]), NUL separators shown as spaces.
fn publisher_argv(port: u16) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let url = format!("srt://127.0.0.1:{port}\0");
    entries
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
        .map(|cmdline| String::from_utf8_lossy(&cmdline).into_owned())
        .filter(|text| text.contains(&url) && text.contains("rawvideo"))
        .map(|text| text.replace('\0', " "))
        .collect()
}

/// An encrypted destination reaches an encrypted listener, which refuses
/// any caller without the same passphrase, while the passphrase never
/// appears in the publisher's argv (world-readable in `/proc/<pid>/cmdline`),
/// its `Debug`, or its stop report.
#[test]
#[cfg(unix)]
fn an_encrypted_srt_stream_keeps_its_passphrase_out_of_the_child_argv() {
    const PASSPHRASE: &str = "argv-hidden-passphrase-77";
    let _guard = serialize();
    if !tools_available() {
        return;
    }
    let directory = tempdir().unwrap();
    let captured_path = directory.path().join("encrypted.ts");
    let key = unique_key("enc");
    let port = free_port();
    let mut receiver = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(format!(
            "srt://127.0.0.1:{port}?mode=listener&passphrase={PASSPHRASE}"
        ))
        .args(["-c", "copy", "-y"])
        .arg(&captured_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        wait_for_udp_bind(port, Instant::now() + Duration::from_secs(10)),
        "SRT receiver never bound its UDP port"
    );

    let format = format(320, 180);
    let mut config = StreamConfig::new(format.clone(), srt_destination(port, &key));
    config.srt = Some(SrtOptions::new(120, Some(PASSPHRASE)).unwrap());
    assert!(!format!("{config:?}").contains(PASSPHRASE));
    let mut streamer = match Streamer::start(config) {
        Ok(streamer) => streamer,
        Err(error) => {
            let _ = receiver.kill();
            let _ = receiver.wait();
            panic!("sink never started: {error:?}");
        }
    };
    let argv = publisher_argv(port);
    if cfg!(target_os = "linux") {
        assert_eq!(argv.len(), 1, "one publisher child: {argv:?}");
    }
    for cmdline in &argv {
        assert!(!cmdline.contains(PASSPHRASE), "argv leaks the passphrase");
        assert!(!cmdline.contains(&key), "argv leaks the stream id");
        assert!(cmdline.contains("-fpre /dev/stdin"), "{cmdline}");
    }

    produce(&mut streamer, &format, 90);
    assert!(!format!("{:?}", streamer.telemetry()).contains(PASSPHRASE));
    let report = streamer.stop();
    assert!(!format!("{report:?}").contains(PASSPHRASE));
    assert_eq!(report.outcome, StopOutcome::Clean, "{report:?}");
    assert_eq!(report.telemetry.failure, None, "{report:?}");
    assert!(report.telemetry.connected, "{report:?}");
    assert!(report.telemetry.muxed_bytes > 0, "{report:?}");

    reap(&mut receiver, Instant::now() + Duration::from_secs(20));
    let bytes = std::fs::read(&captured_path).unwrap_or_default();
    assert!(
        bytes.len() > 4 * TS_PACKET_BYTES && bytes[0] == 0x47,
        "the encrypted listener captured only {} bytes",
        bytes.len()
    );
    assert!(!publisher_alive(port), "an ffmpeg publisher survived stop");
}
