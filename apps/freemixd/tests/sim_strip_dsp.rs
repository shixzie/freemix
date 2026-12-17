//! The simulated daemon's audio render path (AU-005, Protocol 2.75): the
//! persisted per-strip and Master DSP chains are applied to deterministic
//! simulated tones, and `audio_meters` carries the same Master peak, RMS,
//! loudness, and dynamics readings the native daemon reports. A Studio peer
//! demands the meters; a viewer peer receives none, and meter demand never
//! advances the simulated engine or the journal.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    num::NonZeroU128,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use fm_model::{
    AudioBus, Input, InputKind, MainMix, Output, Project, ProjectSettings, Rgba8, Scene,
    SceneAnimation, SimulatedAudio, SimulatedInput, SimulatedVideo, SolidColor, StartupPolicy,
    StreamEndpoint, StreamKey, StreamProtocol, StreamTarget, StreamTargetId,
};
use fm_persistence::{ProjectPosition, ProjectStore, RuntimeRouting, StoredProject};
use fm_protocol::{
    AudioDspTarget, AudioDynamicsMeter, AudioLoudnessMeter, AudioMetersMessage,
    AudioMixerOperation, AudioStripDspStateMessage, CURRENT_PROTOCOL_VERSION, ClientType,
    CommandMessage, CommandPayload, CommandResult, HandshakeRequest, RecorderRealizedState, Role,
    SnapshotMessage, StreamRealizedState, WireInputId, WireMessage, WireRecorderSlot,
    WireStreamTargetId, decode_line, encode_line,
};
use fm_types::strip_dsp::{EqBandKind, StripDsp};
use fm_types::{
    AudioFormat, BusId, ChannelLayout, ColorMetadata, FrameRate, InputId, OutputId, PixelFormat,
    ProjectId, SampleFormat, SampleRate, ScanMode, SceneId, VideoDimensions, VideoFormat,
};
use freemixd::ReadinessRecord;

#[path = "support/heartbeat.rs"]
mod heartbeat;
use heartbeat::Heartbeat;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const WAIT: Duration = Duration::from_secs(30);
/// A Master peak this loud (millionths of full scale) is the -18 dBFS tone.
const TONE_PEAK: u32 = 50_000;

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn wire(value: u128) -> WireInputId {
    WireInputId::from_domain(input(value))
}

fn output(value: u128) -> OutputId {
    OutputId::new(NonZeroU128::new(value).unwrap())
}

fn scene(value: u128) -> SceneId {
    SceneId::new(NonZeroU128::new(value).unwrap())
}

fn bus(value: u128) -> BusId {
    BusId::new(NonZeroU128::new(value).unwrap())
}

/// Stream target 90, bound to project output 30.
const STREAM_TARGET: u128 = 90;

/// Input 1 plays a 440 Hz simulated tone on Program; input 2 is silent.
fn save_project(path: &Path) {
    save_project_with_consumers(path, false);
}

fn save_project_with_consumers(path: &Path, with_consumers: bool) {
    let frame_rate = FrameRate::new(25, 1).unwrap();
    let mut project = Project::new(
        ProjectId::new(NonZeroU128::new(57).unwrap()),
        "Simulated strip DSP",
        ProjectSettings {
            frame_rate,
            video: VideoFormat {
                dimensions: VideoDimensions::new(320, 180).unwrap(),
                frame_rate,
                pixel_format: PixelFormat::Rgba8,
                scan: ScanMode::Progressive,
                color: ColorMetadata::default(),
            },
            audio: AudioFormat {
                sample_rate: SampleRate::new(48_000).unwrap(),
                sample_format: SampleFormat::F32,
                channels: ChannelLayout::stereo(),
            },
        },
    );
    project.add_input(Input {
        id: input(1),
        name: "Tone".into(),
        kind: InputKind::Simulated(SimulatedInput::new(
            SimulatedVideo::Solid(SolidColor::new(20, 40, 220, 255)),
            SimulatedAudio::Sine { frequency_hz: 440 },
        )),
        required_capabilities: Vec::new(),
    });
    project.add_input(Input {
        id: input(2),
        name: "Silent".into(),
        kind: InputKind::Simulated(SimulatedInput::new(
            SimulatedVideo::Solid(SolidColor::new(220, 40, 20, 255)),
            SimulatedAudio::Silence,
        )),
        required_capabilities: Vec::new(),
    });
    project.set_main_mix(MainMix::new(input(1), input(2)));
    if with_consumers {
        project.add_scene(Scene {
            id: scene(1),
            name: "Program".into(),
            background: Rgba8::OPAQUE_BLACK,
            layers: Vec::new(),
            animation: SceneAnimation::default(),
        });
        project.add_audio_bus(AudioBus {
            id: bus(10),
            name: "Program bus".into(),
            sends: Vec::new(),
        });
        project.add_output(Output {
            id: output(30),
            name: "Program output".into(),
            video_source: scene(1),
            audio_source: bus(10),
            startup: StartupPolicy::ReconcileDesiredState,
            required_capabilities: vec!["simulation.output".into()],
        });
        let target = StreamTarget::new(
            StreamTargetId::new(NonZeroU128::new(STREAM_TARGET).unwrap()),
            "Simulated destination".into(),
            StreamProtocol::Rtmp,
            StreamEndpoint::parse("127.0.0.1/live").unwrap(),
            Some(StreamKey::parse("live-key-0001").unwrap()),
            output(30),
        )
        .unwrap()
        .set_running(false);
        project.add_stream_target_checked(target).unwrap();
    }
    let stored = StoredProject::from_project(
        project,
        RuntimeRouting {
            desired_program_id: Some(input(1)),
            realized_program_id: Some(input(1)),
            desired_preview_id: Some(input(2)),
            realized_preview_id: Some(input(2)),
        },
        ProjectPosition::default(),
        Vec::new(),
    )
    .unwrap();
    ProjectStore::new(path).unwrap().save(&stored).unwrap();
}

struct Daemon {
    child: Child,
    address: SocketAddr,
}

impl Daemon {
    /// Starts the simulated daemon (no `--native-media`) on `project`.
    fn start(project: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_freemixd"))
            .arg("serve")
            .arg(project)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).read_line(&mut line);
            let _ = sender.send(line);
        });
        let line = receiver.recv_timeout(STARTUP_TIMEOUT).unwrap_or_default();
        let Ok(readiness) = line.parse::<ReadinessRecord>() else {
            let _ = child.kill();
            let _ = child.wait();
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            panic!("simulated daemon did not start: {line:?} {stderr}");
        };
        Self {
            child,
            address: readiness.address,
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Client {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    heartbeat: Heartbeat,
    commands: u64,
}

impl Client {
    /// Connects and reads the snapshot plus every strip DSP record it
    /// announces.
    fn connect(
        daemon: &Daemon,
        client_type: ClientType,
        role: Role,
    ) -> (Self, SnapshotMessage, Vec<AudioStripDspStateMessage>) {
        let stream = TcpStream::connect(daemon.address).unwrap();
        stream.set_nodelay(true).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut client = Self {
            writer: stream.try_clone().unwrap(),
            reader: BufReader::new(stream),
            heartbeat: Heartbeat::new(),
            commands: 0,
        };
        client.send(&WireMessage::HandshakeRequest(HandshakeRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            build: "sim-strip-dsp-test".into(),
            client_type,
            desired_role: role,
            resume_cursor: None,
        }));
        let WireMessage::HandshakeResponse(_) = client.receive() else {
            panic!("expected the handshake response");
        };
        let WireMessage::Snapshot(snapshot) = client.receive() else {
            panic!("expected the snapshot");
        };
        let mut states = Vec::new();
        while states.len() < usize::from(snapshot.audio_mixer.strip_dsp_states) {
            if let WireMessage::AudioStripDspState(state) = client.receive() {
                assert_eq!(state.revision, snapshot.revision);
                states.push(state);
            }
        }
        (client, snapshot, states)
    }

    fn send(&mut self, message: &WireMessage) {
        self.writer
            .write_all(encode_line(message).unwrap().as_bytes())
            .unwrap();
        self.writer.flush().unwrap();
    }

    fn receive(&mut self) -> WireMessage {
        loop {
            if let Some(beat) = self.heartbeat.due() {
                self.send(&beat);
            }
            let mut line = String::new();
            assert_ne!(
                self.reader.read_line(&mut line).unwrap(),
                0,
                "daemon closed"
            );
            let message = decode_line(&line).unwrap();
            if !self.heartbeat.observe(&message) {
                return message;
            }
        }
    }

    /// Reads one message, or `None` when `timeout` passes without one.
    fn receive_within(&mut self, timeout: Duration) -> Option<WireMessage> {
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout))
            .unwrap();
        let available = match self.reader.fill_buf() {
            Ok(bytes) => !bytes.is_empty(),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                false
            }
            Err(error) => panic!("read failed: {error}"),
        };
        self.reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        if !available {
            return None;
        }
        let mut line = String::new();
        assert_ne!(
            self.reader.read_line(&mut line).unwrap(),
            0,
            "daemon closed"
        );
        Some(decode_line(&line).unwrap())
    }

    fn wait_for<T>(&mut self, what: &str, mut found: impl FnMut(WireMessage) -> Option<T>) -> T {
        let deadline = Instant::now() + WAIT;
        loop {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            if let Some(value) = found(self.receive()) {
                return value;
            }
        }
    }

    /// Waits for `count` consecutive meter samples that satisfy `wanted`,
    /// so a DSP glide has settled; returns the last.
    fn settled(
        &mut self,
        what: &str,
        count: usize,
        wanted: impl Fn(&AudioMetersMessage) -> bool,
    ) -> AudioMetersMessage {
        let mut run = 0;
        self.wait_for(what, |message| match message {
            WireMessage::AudioMeters(meters) => {
                if wanted(&meters) {
                    run += 1;
                } else {
                    run = 0;
                }
                (run >= count).then_some(meters)
            }
            _ => None,
        })
    }

    fn submit(&mut self, payload: CommandPayload) -> CommandResult {
        self.commands += 1;
        let id = format!("command-{}", self.commands);
        self.send(&WireMessage::Command(CommandMessage {
            protocol: CURRENT_PROTOCOL_VERSION,
            id: id.clone(),
            idempotency_key: id,
            expected_revision: None,
            deadline_ms: None,
            payload,
        }));
        self.wait_for("the command result", |message| match message {
            WireMessage::CommandResult(result) => Some(result),
            _ => None,
        })
    }

    fn dsp(&mut self, target: AudioDspTarget, chain: StripDsp) {
        let result = self.submit(CommandPayload::AudioMixer(
            AudioMixerOperation::SetStripDsp {
                target,
                chain: Box::new(chain),
                gesture: None,
            },
        ));
        assert!(
            matches!(&result, CommandResult::Accepted { .. }),
            "{result:?}"
        );
    }
}

fn master_peak(meters: &AudioMetersMessage) -> u32 {
    meters
        .master
        .iter()
        .map(|channel| channel.peak_millionths)
        .max()
        .unwrap_or(0)
}

fn master_rms(meters: &AudioMetersMessage) -> u32 {
    meters
        .master
        .iter()
        .map(|channel| channel.rms_millionths)
        .max()
        .unwrap_or(0)
}

fn master_loudness(meters: &AudioMetersMessage) -> Option<&AudioLoudnessMeter> {
    meters
        .loudness
        .iter()
        .find(|meter| meter.target == AudioDspTarget::Master)
}

fn master_momentary(meters: &AudioMetersMessage) -> Option<i32> {
    master_loudness(meters).and_then(|meter| meter.momentary_millilufs)
}

fn dynamics(meters: &AudioMetersMessage, target: AudioDspTarget) -> Option<AudioDynamicsMeter> {
    meters
        .dynamics
        .iter()
        .find(|meter| meter.target == target)
        .copied()
}

/// A +12 dB peak at the tone's 440 Hz.
fn tone_boost() -> StripDsp {
    let mut chain = StripDsp::DEFAULT;
    chain.eq.enabled = true;
    let band = &mut chain.eq.bands[2];
    band.enabled = true;
    band.kind = EqBandKind::Peak;
    band.frequency_hz = 440;
    band.gain_millidb = 12_000;
    band.q_milli = 1_000;
    chain
}

/// A Master limiter at -12 dBFS, so the boosted tone is held down.
fn master_limiter() -> StripDsp {
    let mut chain = StripDsp::DEFAULT;
    chain.limiter.enabled = true;
    chain.limiter.ceiling_millidb = -12_000;
    chain
}

#[test]
fn simulated_daemon_meters_its_persisted_simulated_tone() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sim-tone.freemix");
    save_project(&path);
    let daemon = Daemon::start(&path);
    let (mut client, snapshot, states) = Client::connect(&daemon, ClientType::Studio, Role::Admin);
    assert_eq!(snapshot.audio_mixer.master_dsp, StripDsp::DEFAULT);
    assert!(states.is_empty());

    let mut previous: Option<AudioMetersMessage> = None;
    let mut samples = 0_usize;
    let meters = client.wait_for("the simulated tone on Master", |message| {
        let WireMessage::AudioMeters(meters) = message else {
            return None;
        };
        assert!(
            master_peak(&meters) >= TONE_PEAK,
            "the simulated tone should reach Master: {meters:?}"
        );
        assert!(
            master_rms(&meters) > TONE_PEAK / 2,
            "the simulated tone should have RMS: {meters:?}"
        );
        if let Some(previous) = &previous {
            assert!(meters.frame > previous.frame, "{previous:?} -> {meters:?}");
            assert!(
                meters.start_sample > previous.start_sample,
                "{previous:?} -> {meters:?}"
            );
            assert!(
                meters.end_sample > previous.end_sample,
                "{previous:?} -> {meters:?}"
            );
        }
        // The BS.1770 400 ms window fills with the tone, and its interval
        // true peak is reported for Master.
        let reading = master_loudness(&meters).is_some_and(|meter| {
            meter.momentary_millilufs.is_some() && meter.true_peak_millidbtp.is_some()
        });
        previous = Some(meters.clone());
        samples += 1;
        reading.then_some(meters)
    });
    assert!(samples >= 2, "only {samples} meter samples arrived");
    let momentary = master_momentary(&meters).unwrap();
    assert!(
        (-40_000..=-5_000).contains(&momentary),
        "Master momentary loudness {momentary}"
    );
}

#[test]
fn simulated_daemon_meters_follow_fade_to_black() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sim-fade-to-black.freemix");
    save_project(&path);
    let daemon = Daemon::start(&path);
    let (mut client, _, _) = Client::connect(&daemon, ClientType::Studio, Role::Admin);
    client.settled("the live simulated tone", 3, |meters| {
        master_peak(meters) >= TONE_PEAK
            && master_momentary(meters).is_some_and(|value| (-40_000..=-5_000).contains(&value))
    });

    // Fade to Black silences Master audio as well as picture; the lossy
    // meters follow it through the signed loudness window.
    let result = client.submit(CommandPayload::FadeToBlack {
        active: true,
        duration_frames: 1,
    });
    assert!(
        matches!(&result, CommandResult::Accepted { .. }),
        "{result:?}"
    );
    client.wait_for("silent Master loudness after fade to black", |message| {
        let WireMessage::AudioMeters(meters) = message else {
            return None;
        };
        (master_peak(&meters) >= TONE_PEAK && master_momentary(&meters).is_none()).then_some(())
    });

    let result = client.submit(CommandPayload::FadeToBlack {
        active: false,
        duration_frames: 1,
    });
    assert!(
        matches!(&result, CommandResult::Accepted { .. }),
        "{result:?}"
    );
    client.settled("the restored simulated tone", 3, |meters| {
        master_peak(meters) >= TONE_PEAK
            && master_momentary(meters).is_some_and(|value| (-40_000..=-5_000).contains(&value))
    });
}

#[test]
#[allow(clippy::too_many_lines)] // recorder and stream consumers in one scenario
fn simulated_daemon_consumes_output_audio_for_recorders_and_streams() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sim-consumers.freemix");
    save_project_with_consumers(&path, true);
    let daemon = Daemon::start(&path);
    let (mut client, _, _) = Client::connect(&daemon, ClientType::Studio, Role::Admin);
    let slot_one = WireRecorderSlot::new(1).unwrap();
    let slot_two = WireRecorderSlot::new(2).unwrap();
    let target = WireStreamTargetId::new(NonZeroU128::new(STREAM_TARGET).unwrap());

    // Simulated recorder slots are synthetically configured and idle.
    client.wait_for("the synthetic recorder slots off", |message| {
        let WireMessage::RecorderStatus(status) = message else {
            return None;
        };
        let sample = |slot| status.samples.iter().find(|sample| sample.recorder == slot);
        (sample(slot_one).is_some_and(|sample| sample.realized == RecorderRealizedState::Off)
            && sample(slot_two).is_some_and(|sample| sample.realized == RecorderRealizedState::Off))
        .then_some(())
    });

    // Slot 1 consumes captured Master audio and reports recording progress.
    let result = client.submit(CommandPayload::RecordStart { recorder: slot_one });
    assert!(
        matches!(&result, CommandResult::Accepted { .. }),
        "{result:?}"
    );
    client.wait_for("recorder 1 recording from captured audio", |message| {
        let WireMessage::RecorderStatus(status) = message else {
            return None;
        };
        status
            .samples
            .iter()
            .find(|sample| sample.recorder == slot_one)
            .is_some_and(|sample| {
                sample.realized == RecorderRealizedState::Recording && sample.elapsed_ms > 0
            })
            .then_some(())
    });
    let result = client.submit(CommandPayload::RecordStop { recorder: slot_one });
    assert!(
        matches!(&result, CommandResult::Accepted { .. }),
        "{result:?}"
    );
    client.wait_for("recorder 1 off", |message| {
        let WireMessage::RecorderStatus(status) = message else {
            return None;
        };
        status
            .samples
            .iter()
            .find(|sample| sample.recorder == slot_one)
            .is_some_and(|sample| {
                sample.realized == RecorderRealizedState::Off && sample.elapsed_ms == 0
            })
            .then_some(())
    });

    // The stream consumes its authored project output's capture audio; its
    // lossy status moves from Starting to Live and its counters climb.
    let result = client.submit(CommandPayload::StreamStart { target });
    assert!(
        matches!(&result, CommandResult::Accepted { .. }),
        "{result:?}"
    );
    let first = client.wait_for("the synthetic stream live", |message| {
        let WireMessage::StreamStatus(status) = message else {
            return None;
        };
        status
            .samples
            .iter()
            .find(|sample| {
                sample.target == target
                    && sample.realized == StreamRealizedState::Live
                    && sample.connected
                    && sample.enqueued_pairs >= 1
                    && sample.muxed_bytes > 0
                    && sample.uptime_ms > 0
                    && sample.bitrate_kbps > 0
            })
            .cloned()
    });
    let later = client.wait_for("the synthetic stream counters climb", |message| {
        let WireMessage::StreamStatus(status) = message else {
            return None;
        };
        status
            .samples
            .iter()
            .find(|sample| sample.target == target && sample.enqueued_pairs > first.enqueued_pairs)
            .cloned()
    });
    assert!(later.muxed_bytes > first.muxed_bytes);
    assert!(later.uptime_ms > first.uptime_ms);

    let result = client.submit(CommandPayload::StreamStop { target });
    assert!(
        matches!(&result, CommandResult::Accepted { .. }),
        "{result:?}"
    );
    client.wait_for("the synthetic stream stopped", |message| {
        let WireMessage::StreamStatus(status) = message else {
            return None;
        };
        status
            .samples
            .iter()
            .find(|sample| sample.target == target)
            .is_some_and(|sample| {
                sample.realized == StreamRealizedState::Stopped
                    && !sample.connected
                    && sample.uptime_ms == 0
                    && sample.muxed_bytes == 0
            })
            .then_some(())
    });
}

#[test]
fn simulated_daemon_applies_a_strip_eq_and_reports_it_in_audio_meters() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sim-strip-dsp.freemix");
    save_project(&path);
    let daemon = Daemon::start(&path);
    let (mut client, _, _) = Client::connect(&daemon, ClientType::Studio, Role::Admin);

    let flat = client.settled("the flat simulated tone", 3, |meters| {
        master_peak(meters) >= TONE_PEAK && master_momentary(meters).is_some()
    });
    let flat_peak = master_peak(&flat);
    let flat_loudness = master_momentary(&flat).unwrap();
    assert_eq!(dynamics(&flat, AudioDspTarget::Master), None);

    // +12 dB at 440 Hz lifts the tone about four times; the Master limiter
    // at -12 dBFS then holds it down and reports its gain reduction.
    client.dsp(AudioDspTarget::Input(wire(1)), tone_boost());
    client.dsp(AudioDspTarget::Master, master_limiter());
    let changed = client.settled("the EQ'd and limited tone", 10, |meters| {
        master_peak(meters) > flat_peak + 50_000
            && master_peak(meters) < flat_peak * 3
            && master_momentary(meters).is_some_and(|value| value > flat_loudness + 3_000)
            && dynamics(meters, AudioDspTarget::Master)
                .and_then(|meter| meter.limiter_millidb)
                .is_some_and(|reduction| reduction > 2_000)
    });
    assert!(
        master_momentary(&changed).unwrap() > flat_loudness,
        "{flat_loudness} -> {:?}",
        master_momentary(&changed)
    );

    // The chains are persisted: a reconnecting Studio peer reads them in its
    // snapshot and still receives the limited meters.
    let (mut reconnected, snapshot, states) =
        Client::connect(&daemon, ClientType::Studio, Role::Admin);
    assert!(snapshot.audio_mixer.master_dsp.limiter.enabled);
    assert_eq!(
        snapshot.audio_mixer.master_dsp.limiter.ceiling_millidb,
        -12_000
    );
    let strip = states
        .iter()
        .find(|state| state.input == wire(1))
        .expect("the edited strip's chain follows the snapshot");
    assert!(strip.chain.eq.enabled);
    assert_eq!(strip.chain.eq.bands[2].gain_millidb, 12_000);
    reconnected.settled("the persisted chain after reconnect", 3, |meters| {
        dynamics(meters, AudioDspTarget::Master)
            .and_then(|meter| meter.limiter_millidb)
            .is_some_and(|reduction| reduction > 2_000)
    });
}

#[test]
#[allow(clippy::too_many_lines)] // one simulated aux-bus routing scenario
fn simulated_daemon_renders_aux_buses_and_reports_their_meters() {
    use fm_model::{AudioSends, AuxBus, AuxBusNumber, BusSendState, SendTap};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sim-aux-buses.freemix");
    save_project(&path);
    let store = ProjectStore::new(&path).unwrap();
    let stored = store.load().unwrap();
    let mut project = stored.project().clone();
    let bus_a = AuxBusNumber::new(1).unwrap();
    let bus_b = AuxBusNumber::new(2).unwrap();
    let bus_c = AuxBusNumber::new(3).unwrap();
    let mut strip = project.input_audio_strip(input(1)).unwrap();
    strip.sends = AudioSends::MASTER
        .with_master(false)
        .with_aux_send(bus_a, BusSendState::UNITY)
        .with_aux_send(
            bus_b,
            BusSendState {
                enabled: true,
                level_millidb: -12_000,
                tap: SendTap::PostFader,
            },
        )
        .with_aux_send(bus_c, BusSendState::UNITY);
    assert!(project.set_input_audio_strip(input(1), strip));
    let mut muted = project.aux_buses().get(bus_c).clone();
    muted.muted = true;
    project.set_aux_bus(bus_c, muted).unwrap();
    assert_eq!(project.aux_buses().get(bus_a), &AuxBus::default_for(bus_a));
    store
        .save(
            &StoredProject::from_project(
                project,
                stored.runtime_routing(),
                stored.position(),
                Vec::new(),
            )
            .unwrap(),
        )
        .unwrap();

    let daemon = Daemon::start(&path);
    let (mut client, _, _) = Client::connect(&daemon, ClientType::Studio, Role::Admin);
    let bus_peak = |meters: &AudioMetersMessage, bus: AuxBusNumber| {
        meters
            .aux
            .iter()
            .find(|entry| entry.bus == bus)
            .map(|entry| {
                entry
                    .channels
                    .iter()
                    .map(|channel| channel.peak_millionths)
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or_default()
    };
    let meters = client.wait_for("the simulated aux bus meters", |message| {
        let WireMessage::AudioMeters(meters) = message else {
            return None;
        };
        (meters.aux.len() == 7
            && meters
                .master
                .iter()
                .all(|channel| channel.peak_millionths == 0)
            && bus_peak(&meters, bus_a) >= TONE_PEAK
            && bus_peak(&meters, bus_b) > 0
            && AuxBusNumber::ALL
                .into_iter()
                .filter(|bus| *bus != bus_a && *bus != bus_b)
                .all(|bus| bus_peak(&meters, bus) == 0))
        .then_some(meters)
    });
    assert_eq!(
        meters.aux.iter().map(|entry| entry.bus).collect::<Vec<_>>(),
        AuxBusNumber::ALL
    );
    let a = bus_peak(&meters, bus_a);
    let b = bus_peak(&meters, bus_b);
    // -12 dB linear is 0.251189.
    let expected = u64::from(a) * 251_189 / 1_000_000;
    assert!(
        u64::from(b).abs_diff(expected) <= 1_000,
        "bus B peak {b} should be about -12 dB from bus A peak {a}"
    );
}

#[test]
fn simulated_daemon_sends_meters_only_to_studio_peers() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sim-meter-demand.freemix");
    save_project(&path);
    let daemon = Daemon::start(&path);
    let (mut studio, _, _) = Client::connect(&daemon, ClientType::Studio, Role::Admin);
    let before = studio.settled("the operator's meters", 2, |meters| {
        master_peak(meters) >= TONE_PEAK
    });

    // A viewer peer is served the snapshot but never the meter stream.
    let (mut viewer, _, _) = Client::connect(&daemon, ClientType::Integration, Role::Viewer);
    let after = studio.wait_for("the operator's next meters", |message| match message {
        WireMessage::AudioMeters(meters) if meters.frame > before.frame => Some(meters),
        _ => None,
    });
    assert!(master_peak(&after) >= TONE_PEAK);
    for _ in 0..5 {
        if let Some(message) = viewer.receive_within(Duration::from_millis(200)) {
            assert!(
                !matches!(&message, WireMessage::AudioMeters(_)),
                "a viewer peer received audio meters: {message:?}"
            );
        }
    }
}
