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
and not in raw pictures at 5 a second. A saved format that the camera has
(`Nv12`, `I420`, `Bgra8`) comes before size and rate; `Rgba8`, the default,
chooses none. Only formats that FFmpeg can be asked for by name take part.
H.264 is taken only when no other format comes within 3 pictures a second of
the asked rate, or above it, at that size; where the H.264 itself stays below
the asked rate, its own rate counts. A camera that gives no picture in the
chosen format is opened again at once without a format, and stays so until it
is unplugged. The daemon's log says at each opening what was asked, offered and
taken, and the capture report of the input has the mode.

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
and timing match exactly. Stream keys and passphrases are secret references, not
project fields.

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
| SRT | FFmpeg | Rendezvous mode is refused. FFmpeg gives no round-trip time |
| RTMP ingest | Written in Blood | No RTMPS. Tried with FFmpeg as the publisher, not with hardware encoders |
| OMT with VMX | Written in Blood | Tried on one machine only |
| Guests (WebRTC) | Written in Blood, with FFmpeg for the codecs | No simulcast. Safari untested. The cryptography was not audited |
| Telephones (SIP) | Written in Blood | Video calls are opt-in. No real carrier was used |
| Linux screens and sound | X11 and PipeWire, written in Blood | KDE's portal not tried |
| Slides | LibreOffice, with poppler or MuPDF | The programs must be installed |
| macOS cameras and screens | AVFoundation and ScreenCaptureKit helpers | Type-checked only |
| Windows capture | Missing | |
| Hardware codecs and zero-copy paths | No evidence | Pictures go through main memory |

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
  given nothing for `timeout_ms` (0 is ten seconds) is connected anew. Until its first media
  it gets three seconds more in every attempt, the longest that it may be calling, because
  FFmpeg does not say when it reached the sender; the daemon does not count from the
  connection itself. A rendezvous gets the same three seconds, though it may call for up to
  thirty: if the other side comes late, its attempt is still dropped and made again. So
  for a sender with key frames more than five seconds apart leave it at 0 or set 10,000 or
  more.
- **What the `media_bytes` of an SRT input count.** The compressed picture, or the sound if
  only that is taken, as it came out of the connection. Of a damaged stream they are what
  arrived: damaged packets count, without the part they lost. FFmpeg counts them by a copy
  of the stream. From FFmpeg 8.0 on that copy is the last output, because FFmpeg can stop
  for good on a stream with losses if it is the first (seen on 9.1). Older releases, and one
  that does not tell its version, keep it first: they would end the input's sound on
  pictures without an early key frame, and 7.1.5 was not seen to stop.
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
