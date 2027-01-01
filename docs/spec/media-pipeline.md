# Media pipeline

[Specification index](README.md)

Last updated: 2026-12-26

Sections 1 to 10 are requirements. Section 11 says how the present tree does it and
what is missing.

## 1. End-to-end flow

```mermaid
flowchart LR
    Capture["Capture / network / file"] --> Demux["Demux + decode"]
    Demux --> Normalize["timestamp + format negotiation"]
    Normalize --> Sync["frame synchronizer"]
    Sync --> Process["effects / key / transform"]
    Process --> Compose["mix + layers + overlays"]
    Compose --> Renditions["shared output renditions"]
    Renditions --> Display
    Renditions --> Encode
    Encode --> Record
    Encode --> Stream
    Normalize --> Audio["resample + map + DSP + buses"]
    Audio --> Record
    Audio --> Stream
    Audio --> Devices["audio / embedded outputs"]
```

The graph renders common work once. A 1080p program used by a display, recorder,
and stream is one composite with downstream forks unless color, overlay, frame
rate, or resolution requirements differ.

## 2. Frame contracts

`VideoFrame` describes format, dimensions, visible region, field order, sample
aspect ratio, color primaries, transfer, matrix, range, alpha mode, timing,
memory domain, and readiness/release synchronization.

Storage variants:

- planes in main memory, from a pool;
- an image in the renderer's GPU memory;
- a shared surface of the system, named by a token.

`AudioBlock` contains planar `f32`, sample rate, channel layout, timing, clock
domain, sequence, and discontinuity. Internal audio defaults to 48 kHz planar
float; boundaries convert only when required.

`EncodedPacket` represents a compressed access unit without forcing decode. It
contains codec/config generation, PTS, DTS, duration, timebase, random-access
and dependency flags, discontinuity, side data, stream/channel identity, and an
owned payload lease. Codec configuration changes are explicit events. Muxers
cannot assume PTS equals DTS.

`TimedData` carries timecode, captions/subtitles, SCTE-class markers, ANC/VANC,
camera metadata, and protocol-specific side data with a declared schema and
clock domain. Unknown data can pass through only when the selected sink declares
safe support.

Frames are immutable after publication. Pools own recycling. Every queue
documents whether producers transfer, share, or retain ownership.

The frame types (`freemix.frame`) hold no Vulkan or system handle. A frame outside
main memory carries a lease: its memory domain, opaque IDs, tokens for ready and
release, and the owner that must give it back. A producer and a consumer that cannot
share a surface shall agree on one explicit copy.

A local preview through a shared surface shall also carry the engine's identity, the
GPU, the frame number and an answer when it is released. The engine shall take back
every lease when a client dies or is late. If anything does not match, the preview
goes over the control connection instead.

## 3. Source lifecycle

1. Enumerate factories and capabilities.
2. Resolve the project selector to a concrete device/stream/file.
3. Negotiate mode, clock, and memory domain.
4. Allocate bounded pools and warm decode.
5. Start into preroll; do not expose half-initialized media.
6. Mark ready after minimum video/audio buffers and timestamp validation.
7. Publish health and measured latency.
8. On loss, emit discontinuity, activate fallback, and retry according to policy.
9. On recovery, preroll and switch at a safe boundary.

Changing a source preserves input UUID and downstream settings. The old source
continues until the replacement is ready, then retires after outstanding frames.

## 4. Video synchronization

For each output tick, the synchronizer selects a frame from each active input
using mapped presentation time. Policies:

- `live_nearest`: choose nearest valid frame within tolerance;
- `drop_late`: drop frames that cannot make the deadline;
- `hold_last`: reuse last valid frame during short gaps;
- `strict`: fail the route rather than conceal timing;
- optional blend/interpolation node for deliberate conversion.

Interlaced sources preserve field metadata until an output or effect requires
deinterlacing. Supported policies include weave, bob, blend, and motion-adaptive
backend when available. Tests cover field order and cadence.
A file is probed for its field order, a camera's is the scan mode saved with the
input, and a network stream says it with every picture. A stream that begins
interlaced is opened again with a deinterlacer at once. One that turns
interlaced later (a channel after a film, a camera after its slate) gets a
second connection beside the first over SRT and over multicast UDP and RTP, and
the first plays on until the other has pictures. Over HTTP (playlists too),
RTSP, RTMP and TCP a second connection might start a recording again from its
beginning, on air. So there, over unicast UDP and RTP, whose port only one
reader can have, and where a server takes one reader only, the pictures stay
combed until the next connection of the open input, which has the deinterlacer.
A live stream has it at once when the operator closes and opens its input. That
does not help a recording: it begins with its progressive part again, and is
combed again after the turn. A progressive stream has no deinterlacer and none
of its delay.

A camera on Linux opens in one of the modes it lists: the nearest size to the
saved one, then the nearest rate, then the best pixel format, raw before Motion
JPEG. So a webcam that reaches 1080p30 only in Motion JPEG is opened in that,
and not in raw pictures at 5 a second. A size that is slow is passed over for
the nearest one that is not: slow is less than half of the best rate that the
camera gives in any size at least half as wide, counted up to the asked rate and
up to 30. Webcams list sizes for photographs at 2 a second. A size whose saved
rate is as low stays. A size of another shape than the saved one is passed over
for the nearest in width that has its shape within a fiftieth (of two as near
the larger), if that is at least half as wide, no more than 3 pictures a second
slower (both counted up to 30), and not in H.264 where the other is not. So a
webcam with 1280x960 and 1280x720 fills a show of 1920x1080 with its 1280x720,
and has no bars. The log and the input's row name the size that was passed over
and why. A saved format that the camera has (`Nv12`, `I420`, `Bgra8`) comes
before size and rate; `Rgba8`, the default, chooses none. Only formats that
FFmpeg can be asked for by name take part. H.264 is taken only when no other
format comes within 3 pictures a second of the asked rate, or above it, at that
size; where the H.264 itself stays below the asked rate, its own rate counts. A
camera that gives no picture in the chosen format is opened again at once
without a format, and stays so until it is unplugged. The daemon's log says at
each opening what was asked, offered and taken, and whether the camera came back
with another list. What the camera then gives is read from FFmpeg's description
of it, since a driver may take another size without a word: the capture report
has that mode, and Studio and `freemix-cli input list` say it where it is not
the saved one. A rate within a hundredth of the saved one is the same, as 29.97
is 30.

## 5. Audio pipeline

Per source:

```text
capture/decode -> clock correction -> sample-rate conversion -> channel map
-> input delay -> polarity/trim -> plugin/native DSP -> fader/pan
-> bus send matrix
```

Per bus:

```text
sum -> bus DSP/plugins -> limiter/meter -> destinations
```

The sound of a capture device waits for 15 ms (20 ms for screen and window
sound) plus the longest piece that the device hands over at a time, at most
100 ms. The pieces are measured where they are read, against the time, so the
show's own lateness does not count; the size changes when three seconds in a row
show longer pieces, or five much shorter ones. A sound device starts after a quarter
of a second, in the middle of what its queue swings around, so that its delay
holds still from then on. A device with longer pieces is
reported (`device_reserve_limited`). When sound is missing, what is there is
played and the rest of the pull is silent; what comes late is played late. After
250 ms without sound the clock starts afresh. Sound that stays more than 40 ms
late for a second is left out, and so is what a show that stood still left over,
each with a crossfade of 20 ms. The media report gives `device_delivery_frames`
and `device_missing_frames`; a session file lists each such spell of a sound
device under `dry` in show frames from the session's first, `end` exclusive, with
the missing `samples`. Both count at most ten seconds of one hole: a device that
is quiet for longer is idle.

When PipeWire changes its block size during a show, a device's sound has a hole
of up to about 93 ms at 48 kHz; FreeMix reports the hole. The device's sound
itself comes later then, and on a busy computer the hole can be longer. Any
program that opens or closes a sound device can cause such a change. To keep the
block fixed for a show, set it before the show, as the user whose PipeWire it is:

```text
pw-metadata -n settings 0 clock.force-quantum 1024
```

It holds until it is set to 0, or until PipeWire starts again. Setting it can be
such a change itself, so do not do it on air.

The audio plan shall be flat and preallocated. Parameter changes must not wait on a
lock. Gain changes interpolate over a configured sample window.
Plugin latency contributes to delay compensation. A plugin that cannot complete
within its budget is bypassed and reported.

Meters use peak, true peak where enabled, RMS, and EBU/ITU-style loudness
windows. Meter transport is decimated and lossy; audio processing is not.

## 6. Backpressure

Every edge has a maximum depth, memory budget, and overflow action.

| Path | Default policy |
|---|---|
| Live capture to sync | Drop oldest video; never build latency silently |
| Audio capture | Consume continuously; drift-resample; report underrun/overrun |
| File playback decode | Pause producer at high watermark |
| GPU submission | Reject plan if worst-case in-flight budget is impossible |
| Live stream encoder | Drop/pace video within policy; preserve audio; reconnect sink |
| Recorder | Bounded staging; warn on sustained disk latency; split/stop affected sink safely |
| Remote preview | Reduce cadence/quality, then drop |
| Telemetry | Coalesce latest |

Queue depth is not a user-facing “latency” control unless its relationship to
timing is explicit.

## 7. Recording

Recorders receive a selected logical video output and explicit audio channel
map. Each recorder:

1. validates encoder, muxer, disk, and estimated capacity;
2. writes a sidecar recovery journal before accepting media;
3. starts at a clean video/audio boundary;
4. rotates segments on duration, size, timecode, or command;
5. periodically commits recoverable container state;
6. finalizes asynchronously on stop while status remains visible; and
7. verifies the resulting duration/tracks and records a checksum when requested.

ISO recording taps normalized sources before composition, ideally before
unnecessary decode/re-encode when the transport and container are compatible.
Its manifest records shared clock mapping and source discontinuities for post.

Packets can also be recorded as they arrive:

```text
network/demux -> validate codec config/timestamps -> optional bitstream filter
-> segment/index -> replay or ISO mux
```

The graph compiler selects it only when codec, framing, color/audio metadata,
timebase, random-access cadence, and destination container are compatible.
Otherwise it inserts decode/normalize/encode explicitly. Passthrough and decoded
branches may coexist from one demuxer.

## 8. Instant replay

Replay uses append-only media segments plus an event database; events reference
time ranges and camera IDs rather than copying media.

- Up to eight synchronized camera records.
- Separate storage roots may be assigned per camera.
- Two playback channels, independently controlled or linked.
- Mark in/out and “last 5/10/20 seconds.”
- Multi-angle events, multiple tags, notes, folders, and at least 20 named lists
  with effectively unbounded event counts.
- Jog, shuttle, reverse where codec/index permits, variable speed, angle changes,
  transitions, background music, and configured audio source.
- Four-angle quad view and replay multiview.
- Export while recording continues.

The disk allocator estimates retention, protects active event ranges, and never
deletes media still referenced by an event without a confirmed policy.

## 9. Streaming and network output

Each destination owns reconnection state and statistics. Encoded renditions are
shared only when codec settings, resolution, frame rate, color, GOP, audio map,
and timing match exactly. New SRT outputs in Studio save a credential policy.
The operator enters the stream ID and passphrase for each launch.
[Credential handling](security-reliability.md#2-secure-defaults) describes the
remaining exposure for projects that already contain credentials.

Congestion must not block the compositor. The sink reports send queue,
round-trip time, loss/retransmission, bitrate, encoder latency, and last
successful media timestamp.

## 10. Latency accounting

The engine timestamps:

- capture arrival;
- decode completion;
- synchronizer selection;
- GPU submit and completion;
- encode submit and completion;
- sink write/send; and
- presentation feedback where an API provides it.

Operator statistics shall show median, p95, and worst recent values by stage. Optional
QR/audio-loop measurement fixtures validate true glass-to-glass latency.

## 11. Present implementation

| Part | How it is done | Limits |
|---|---|---|
| Files, most streams, encoding | FFmpeg child processes (`freemix.live_source`, `freemix.live_sink`) | The children have no sandbox of their own |
| SRT | FFmpeg with libsrt | Rendezvous needs a qualified FFmpeg build. FFmpeg supplies no round-trip time or packet loss counters |
| RTMP ingest | Written in Blood | No RTMPS. Tried with FFmpeg as the publisher, not with hardware encoders |
| OMT with VMX | Written in Blood | Tried on one machine only |
| Guests (WebRTC) | Written in Blood, with FFmpeg for the codecs | No simulcast. Safari untested. The cryptography was not audited |
| Telephones (SIP) | Written in Blood | Video calls are opt-in. No real carrier was used |
| Linux screens and sound | X11 and PipeWire, written in Blood | KDE's portal not tried |
| Slides | LibreOffice, with poppler or MuPDF | The programs must be installed |
| macOS cameras and screens | AVFoundation and ScreenCaptureKit helpers | Type-checked only |
| Windows capture | Missing | |
| Hardware codecs and zero-copy paths | No evidence | Pictures go through main memory |

- **Set up an SRT output in Studio.** In `freemix-studio --projects`, open
  or create a show. Select **Allow native media**, **SRT settings…**, then
  **New target…**. Choose the video output, enter the numeric IP and port
  twice (for example `192.0.2.5:9001` or `[2001:db8::5]:9001`), and set
  latency and video bitrate. The ranges are 20–60000 ms and 1000–100000 kbps.
  Encryption is on by default. **Save target** leaves the stream stopped
  and clears all SRT permissions. Five stream destinations fit in a project.
- **Replace an SRT destination.** Select one stopped output without a
  backup and choose **Edit target…**. Confirm the address and replacement.
  If this target has stored credentials, separately confirm removing them.
  Older copies and the journal can still contain those values. The project
  must be unlocked, offline and private. A different bundle, a changed
  revision or changed destination settings invalidate the edit.
- **Allow a route for this launch.** Return to **SRT settings…** and
  select a saved route. An input keeps its project mode. For an output,
  choose a connection mode, video codec and any extra audio tracks.
  Apply each track before approving the route. Repeat the displayed address
  exactly. For a new or converted output, enter the stream ID for caller mode
  (1–512 printable ASCII characters) and a passphrase if encrypted (10–79
  visible ASCII characters without spaces). Select **Allow route**, then
  **Back to project** and **Start Project**. Start the stopped stream on
  the Outputs page. **Revoke route** removes its approval and credentials.
  Rejoining a running daemon cannot give it new credentials or permissions.
- **SRT launch permissions on the command line.** Use `freemixd serve` with `--native-media` or
  `freemix-studio --project` with the same SRT options. Studio selects native media
  for these grants. A dedicated input uses `--srt-input ID=MODE:IP:PORT`, matching
  its project mode and numeric address. Leave that ID out of `--allow-network-input`.
  Choose `--srt-input-media ID=av|video|audio` and `--srt-input-channels ID=N`
  for one to eight channels on the first audio track. The defaults are both media
  and two channels. Select `--srt-input-pairs ID=N` for one to four separate stereo
  tracks instead. This requires audio and cannot be combined with
  `--srt-input-channels` on the same input. In Studio, use **Input channels** and
  select a number for a single track or **N × 2** for separate stereo tracks.
  An output uses `--allow-stream ID` and `--srt-output ID=MODE:IP:PORT`. This
  permission covers one matching SRT endpoint and excludes a backup. The mode is
  `caller` or `listener`. Use `rendezvous` only with `--srt-rendezvous-ffmpeg`
  on a build verified to bind a local address. A listener outside loopback requires a
  passphrase. Keep passphrases and stream IDs out of arguments.
  `--srt-input-key ID=BITS` and `--srt-output-key ID=BITS` select 128, 192 or 256
  bits, with 256 as the default. Selecting a key length requires a passphrase.
  For outputs using per-launch credentials, route flags alone cannot start
  a stream. Studio supplies the private input separately.
- **SRT video and latency.** `--srt-output-codec ID=h264|hevc` selects video per
  approved destination. The default is H.264. If an encoder is missing the destination
  fails and the other outputs continue. The SRT status shows the requested codec
  even when that destination cannot start. `--srt-output-latency ID=MS` sets 20 to
  60000 ms for one launch, overriding the project's `srt_latency_ms` (default 200).
  Set it at least as high as the receiver requests so the sender reserves enough
  buffer for that delay. The status shows the local value. Each peer uses the larger
  of the two values. `--stream-depth 10` needs `--linear-video` and encoders that
  support the requested depth for all affected streams.
- **Split audio.** The MPEG-TS stream carries the main stereo mix in AAC-LC first.
  Add `--stream-track 5:English=aux:A --stream-track 5:Spanish=aux:B --stream-track 5:French=aux:C`
  to send eight channels as four stereo pairs on stream 5. The labels identify
  tracks in the show. Receivers get the tracks in that order without the labels.
  `--stream-track-codec 5=aac` is the default. `ac3` selects AC-3 for the extra
  tracks only, up to six channels each. Only buses can supply these tracks.
  To receive that example on input 3, select `--srt-input-pairs 3=4`. The first two
  channels of each track become channels 1–2, 3–4, 5–6 and 7–8 in the mixer.
  Each track follows its own timestamps from the same origin. A missing track
  causes the connection to fail. It cannot silently retry with video alone.
- **SRT and RTMP inputs whose sound comes before its pictures.** The sound waits for its
  own picture, up to about five seconds. Meanwhile the input is silent and keeps its last
  picture, or shows nothing if it has had none, and its status is `buffering`. After that
  the sound plays alone: the input is `playing` with the fault `no_pictures`. Pictures that
  come later are shown in step, after a gap in the sound: less than a second, or one to two
  if an RTMP publisher had sent no key frame until then, because its decoder starts again.
  After such a wait pictures that stay more than two and a half seconds late are not shown. An RTMP publisher that announces no
  pictures is heard after two seconds, without a fault. `--rtmp-record` stores its sound in
  a file of its own, from the first packet on; so it does when announced pictures have not
  come for twelve seconds, or have stopped for that long. The next key frame begins a new
  file, with both; so does the first key frame after more than two seconds without a picture.
  Sound that waited two seconds or more between two files, because the pictures stopped and
  came back, is stored in a file of its own first; less than that is in no file. Nor is the
  sound before the first key frame of each connection, up to 12 s: a file begins with a picture.
  Up to 12 s of sound that waits for the pictures are also in no file if in that time the sound
  itself breaks off for more than two seconds, the encoder changes its sound settings, or the
  recorder's queue overflows. All of it is counted in `publishers.recordings[].sound_left_out_ms`,
  but for less than two seconds before a first key frame, and from two seconds on `note` says it.
  If only the sound pauses, a microphone that is off, the file goes on with every picture and
  the sound comes back in its place. If the pause and what follows it up to the next key frame
  last more than 14 s together, the file ends there, and the pictures up to that key frame are in
  no file.
  Each input gets at most 99 files in one launch, and files of sound alone count among them:
  after that nothing more of it is recorded, and its status says `storage`, as for a full disk. A file of sound alone plays anywhere, but replay and the recording
  session go by pictures and cannot use it: the media status counts such files in
  `publishers.recordings[].sound_only` and says so in `note`. A connection that left no file
  says why in `reason`: `keyframe` or `no_media`. A publisher that sends a picture
  less often than every five seconds loses sound each time. An SRT sender may be heard only
  after about eight seconds if the daemon joins long before its next key frame, because
  FFmpeg looks at the stream first (8.0 s in one measurement). An SRT caller input that has
  given nothing for `timeout_ms` (0 is ten seconds) is connected anew. Until the first
  media on each attempt, a caller gets three more seconds and a qualified rendezvous
  gets thirty. FFmpeg does not report when the sender accepted the connection.
  A rendezvous output gets the same thirty seconds until FFmpeg first reports progress.
  The ordinary stall limit applies after that. For a sender with key frames more than
  five seconds apart, leave `timeout_ms` at 0 or set it to at least 10000.
- **How long a network input may give nothing.** After `timeout_ms` without media it is connected
  anew, or fails if it has no attempts left. 0 is ten seconds, and 600,000 is the most. An input that
  FFmpeg reads, and a recording by `--record-direct`, count 1 to 99 as 100; an SRT input
  (`--srt-input`) and an RTMP publisher count everything below 1,000 as 1,000. No such number keeps a
  project from opening.
  A connection over RTP gets at least ten seconds until its first media, because FFmpeg needs up to
  six to join MPEG-TS over RTP with MP2 sound (5.9 s at most in our measurements). So with a
  `timeout_ms` of 2,000 a picture that stops is told after two seconds, but an RTP sender that is
  silent from the start, and each try to reconnect to one, takes ten: with three attempts the
  input is `failed` about 33 seconds after the loss instead of about 9. An RTP stream without sound
  whose key frames are more than ten seconds apart may be given up before its first picture; give it
  a longer `timeout_ms`.
- **A network input that gets pictures and does not play says what it waits for.** After eight
  seconds of `buffering` during which pictures kept arriving, its row, `waits_for` in
  `/api/media/status` and one line in the log for each connection name it: the sound, or how many
  pictures it needs at once and how many it had then. A URL input can name only the sound. An
  input without pictures says nothing more than `buffering`.
- **What an SRT or RTMP input learns from a stall.** Each time its queue runs dry and plays
  again it waits for two pictures more, up to ten for SRT and half a second for RTMP. After ten
  minutes of pictures without another it asks for two fewer, down to what it began with, and the
  delay is given back a picture at a time with the pitch of the sound kept. A new connection keeps
  what was learned; the end of a connection teaches nothing. While it holds more than at its
  start its row says "about N ms later than at its start, after M dry spells", as does `later` in
  `/api/media/status`. N is what it now waits for and what came at once after the stall and is
  still to give back, which takes three seconds and more for each picture. Until the queue was
  judged again, five to ten seconds after the stall, the row says "at least N ms", N being what it
  waits for alone, and `later` has `least`. "About N" is too small by up to
  the group less one picture if pictures arrive several at a time, and by two pictures for up to
  five seconds after the input asks for fewer. An SRT input that is to have sound and gets none
  always plays from a full queue: it is not later, and says nothing.
- **What the `media_bytes` of an SRT input count.** The compressed picture, or the sound if
  only that is taken, as it came out of the connection. Of a damaged stream they are what
  arrived: damaged packets count, without the part they lost. FFmpeg counts them by a copy
  of the stream. From FFmpeg 8.0 on that copy is the last output, because FFmpeg can stop
  for good on a stream with losses if it is the first (seen on 9.1). Older releases, and one
  that does not tell its version, keep it first: they would end the input's sound on
  pictures without an early key frame, and 7.1.5 was not seen to stop.
  For audio-only reception of two or more separate stereo tracks, the decoder
  joins tracks through a complex filter. FFmpeg connects that filter after all
  counting copies, so the receiver skips the copy to prevent a stall. In that
  mode `media_bytes` and `bitrate_kbps` stay zero. Sample counts, packet damage
  warnings and connection health remain available.
- **Pictures** are 8-bit RGBA by default. `--linear-video` asks for the linear float
  path. Both run on the CPU ([gpu-and-rendering.md](gpu-and-rendering.md) section 5).
- **Replay** stores uncompressed RGBA8 and stereo sound, in one folder for all
  cameras. The separate storage roots and four audio channels of section 8 are
  missing. Eight cameras at once were not measured.
- **Recording** survived 200 simulated power cuts on ext4. Recordings are
  written by disk workers, not on the show's thread. Before that change a stalled
  recording disk held the show for up to 1.49 s; the stall has not been measured
  again since.
- **Network cameras** can be recorded as they arrive (H.264). OMT cannot, because its
  pictures fit no standard file.

The [ledger](../../blood/roadmap.toml) has the evidence and the gap of each feature.
