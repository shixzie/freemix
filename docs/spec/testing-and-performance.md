# Testing and performance

[Specification index](README.md)

Last updated: 2026-12-26

Sections 1 to 7 are requirements. Section 8 says which tools exist and section 9
what was measured.

## 1. Kinds of test

1. Tests of commands, revisions, routing and plans without devices.
2. Tests with a simulated clock for scheduling, transitions, playback, drift and
   replay.
3. Signal tests with generated video, audio and timecode.
4. One contract test for each kind of source, sink, codec and GPU renderer.
5. Picture and sound tests against a reference, for composition, colour, effects
   and audio processing.
6. Tests of the built daemon with real files, protocols and other programs.
7. Tests with real hardware.
8. Tests by people who operate a show.
9. Long runs, damaged networks and recovery.

Every row of the feature list shall name at least one test. Such a test is evidence
for a part of the row. It is not acceptance of the row.

## 2. Reference shows

These are loads for acceptance, not minimum requirements. No machine has passed one.

### Profile A: HD studio

- 1920x1080p60 Rec.709 output;
- eight live 1080p60 sources, four with embedded audio;
- two 4-layer scenes, eight available overlays, one animated title;
- Program, Preview, two multiviews;
- one high-quality program recording;
- one 1080p60 stream encode to two destinations sharing the rendition;
- four ISO recordings;
- native studio UI and one remote multiview.

Pass: zero Program audio discontinuities, no sustained A/V sync error above 20 ms,
no output frame drops caused by FreeMix after warm-up, and bounded memory over a
4-hour run on certified reference hardware.

### Profile B: UHD production

- 3840x2160p60 10-bit capable path;
- four UHD inputs plus four HD inputs;
- four-layer Program composition and animated keyed graphics;
- UHD Program record, UHD external output, HD stream rendition;
- scopes at reduced cadence.

Pass thresholds are certified for each combination of GPU, codec and device. The UI
must say before air if the machine cannot meet the budget.

### Profile C: replay

- eight synchronized 1080p60 camera records;
- two replay playback channels;
- four-angle quad view;
- simultaneous event creation, variable-speed playback, highlight export;
- separate storage groups.

Pass: recording stays continuous during playback and export; event marks stay within
one source frame of the intended time; storage pressure is visible before loss.

## 3. Frame time and latency

**The frame-time targets are targets for the GPU renderer.** A frame has 33.3 ms at
30 pictures a second and 16.7 ms at 60. The GPU renderer is not connected to the
daemon, so no target is met or missed yet. It has run on one real device, an Apple M5,
outside a show.

Every frame time in the ledger comes from the CPU renderer. Those are figures of the
fallback. They must be named so wherever they are quoted.

For a 1080p60 camera to a display on certified hardware, the target is about two
output frames, without the latency of the camera and the display:

| Stage | Target |
|---|---:|
| Capture handoff and sync selection | <= 0.5 frame typical |
| GPU effects/composition | <= 0.5 frame GPU execution |
| Output queue/presentation | <= 1 frame typical |

Remote, browser, decode, deinterlace, rate conversion, plugin and encode paths add
latency, which shall be measured. Results give the median, p95, p99 and maximum, not
one average.

Audio round trip and audio-to-video sync are measured apart. The audio block size
depends on the device. The engine must be stable at the smallest certified size.

## 4. Generated test media

Generators shall produce:

- frame number, timestamp, cadence, colour bars, ramps, gamut and range patches;
- key edges and premultiplication traps;
- interlaced moving wedges and field-order markers;
- HDR metadata and transfer ramps;
- audio impulses, sweeps, phase, silence, loudness and drift for each channel;
- damaged timestamps, missing frames, clock jumps and discontinuities;
- camera slates with a common flash and pop, for replay.

Frames are compared by hash only where the path is bit-exact. Other pictures use a
stated tolerance.

## 5. Contract tests

Every source shall pass: list, open, start, stop, reopen, format choice, timestamps,
signal loss and return, hot-plug, queue overflow and leak tests.

Every sink shall pass: start, backpressure, drain, stop, restart, refused format,
device loss, timestamp continuity and error reports.

Every codec shall pass: true capability reports, flush, seek, colour and audio
metadata, used-up hardware sessions and software fallback.

The GPU renderer shall pass: the same picture as the CPU renderer within the stated
tolerance, for every shader, on each of the three systems.

## 6. Damaged networks

Tests shall add delay, jitter, reordering, duplicates, loss, less bandwidth,
disconnects, DNS changes, NAT/TURN and expired certificates. They check that:

- control commands are ordered, and a repeated one acts once;
- SRT, WebRTC and RTMP recover as configured;
- previews get worse without harm to Program;
- guests keep their identity and mix-minus after a reconnect; and
- streams and recordings fail independently.

## 7. Reliability

- A 24-hour show with switching, title and data updates and reconnects.
- A 72-hour run without a UI for a release candidate.
- 1,000 project loads in simulation.
- Repeated crashes of the UI and the plugin host while the show is on air.
- Loss of the GPU device and of the renderer process.
- A crash before and after each step of a command. An action that cannot be undone
  must never run twice.
- Outputs of several clocks, where one starts late or fails.
- No allocation, waiting lock or blocking system call in an audio callback.
- A plugin that is late or crashes, with a bypass that does not click.
- A slow, full or removed disk, and a killed process, for every recording format.
- Hot-plug loops for displays, audio, cameras and controllers.
- Memory, handles, threads and the journal stay bounded.

The longest recorded run of the built daemon is two hours, on an earlier version.

## 8. Gates and tools

Run these from `blood/`. They need Blood 0.0.28 and Clang 16 or newer. Always name
the packages and a compiler database of your own.

| Gate | What it judges |
|---|---|
| `blood check --db DB PACKAGE...` | Types, effects and dependencies, also in code that no test calls. |
| `blood test --db DB PACKAGE` | The tests of a package. |
| `freemix-verify check ..` | The ledger: manifests, roadmap and coverage table agree. |
| `freemix-verify deps ..` | The dependency rules between packages. |
| `freemix-verify matrix ..` | Writes the [coverage table](../../blood/coverage.md) again. |
| `freemix-verify run .. DB ID...` | Runs the tests that a feature row cites, for 1 to 16 rows. |
| `tools/e2e/*.sh` | Scripts against built programs. [MANIFEST.tsv](../../blood/tools/e2e/MANIFEST.tsv) lists each with its programs, packages, time and needs. |
| `tools/e2e/quality.sh` | bandage and `blood lint`. A finding that is not in the baselines fails. |
| `tools/e2e/mem_daemon.sh` | Builds the daemon within a memory limit of 11,264 MiB. |

Rules for reading results:

- A script that lacks something prints `NEEDS` and ends with 77. That is not a pass.
- FFmpeg tests skip without `ffmpeg` and `ffprobe`. Set `FM_REQUIRE_FFMPEG=1` when
  that must fail.
- Six tests are refused on Linux by design.
- Tests cover only the current protocol (2.203) and project schema (119).
- Some scripts have no recorded pass on the present tree. The ledger names them.

**CI.** `.github/workflows/blood.yml` judges a change with `fmci`
([README](../../blood/tools/ci/README.md)) on GitHub's `ubuntu-latest` runner, with
`fmci change --here` inside the CI image. The job that runs the change needs no secret.
`.github/workflows/tools.yml` needs no secret. It runs the tests of
the CI tools and refuses Rust files.

## 9. State of the evidence

Linux x64 is the only system on which whole shows were tested. On macOS arm64 the Metal,
Vulkan, VideoToolbox and offscreen window tests passed on an Apple M5. Linux arm64 is in
progress, and there is no evidence for Windows.

In one run of the frozen tree 8,554 of 8,561 tests passed. The seven others passed
when run alone. The quality gate was red shortly before that freeze.

The ledger has 117 rows: 89 `exercised`, 18 `adapter`, 10 `blocked`. No row is accepted
as finished. Each states its gap.

Not done at all: a show on a graphics card, a physical capture or output card, a Studio
window used by a person, and an independent security review.

## 10. Counters

The daemon shall measure, at low cost:

- time and queue depth of each stage;
- GPU pass times and memory;
- capture, decode, render, encode and sink times;
- longest audio callback, underruns and drift correction;
- recorder throughput and time until the disk is full;
- network queue, loss, retransmission and round trip;
- time from command to acceptance and to effect.

On Linux, frame times, alerts and machine counters include the busiest
reporting DRM card when its load sensor is available. The daemon reports
its own hardware encoder jobs separately from device capacity. Missing
readings remain unavailable. FFmpeg does not give the round trip of an
SRT link.

## 11. Release gates

Before a public release:

- all gates of section 8 pass on the released commit;
- `fmci` runs on every change;
- the GPU renderer passes on real cards on each supported system;
- capture and output hardware is tested in a lab;
- the profiles of section 2 that the release claims have passed;
- installer, update, rollback, signing and the list of components are checked;
- licences are complete, and the independent security review is done; and
- no known loss of a P0 or P1 feature and no unexplained slowdown over 5 % is open.
