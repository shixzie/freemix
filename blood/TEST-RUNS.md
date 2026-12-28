# FreeMix working-tree test record

## 27–28 December 2026 UTC

These are engineering runs against successive local changes to
`b8d67bc14140`. The Linux daemon reports `freemixd 0.1.0`, protocol
`2.201`. The scripts used the binaries and sources of the change under
test. An earlier measurement does not certify a later build. The release
still requires the [sittings and evidence](CERTIFICATION.md).

Boat ran Debian 13 x86-64, Blood 0.0.23 and FFmpeg 7.1.6. The large
machines had eight virtual CPUs and 16 GiB RAM. Browser runs used
Chromium 156 and Firefox 153.9.0. Networks stayed local to the test.
The Apple tests used an M5 on macOS 27.3, with targeted native tests
and no full Mac product build.

### Reproduce a check

Start in `blood/` with the programs listed for that check in
[MANIFEST.tsv](tools/e2e/MANIFEST.tsv). Use an optimized daemon for
timing. Keep each run's private work directory separate. Only run
device simulations in a disposable test environment. For example, on
the Linux build machine with the locked dependencies already fetched,

```sh
export FM_BIN="$PWD/dist"
mkdir -p "$FM_BIN"
db=$(mktemp -d)
blood check --db "$db" apps/freemixd apps/freemix-cli
blood build --release --db "$db" freemixd_main.main -o "$FM_BIN/freemixd"
blood build --release --db "$db" freemix_cli_main.main -o "$FM_BIN/freemix-cli"
run_case() {
    FM_WORK=$(mktemp -d) sh "tools/e2e/$1.sh"
}
run_case trigger_daemon
run_case modulation_daemon
run_case lighting
run_case clip_grid
run_case beat_launch
BEAT_FPS=30000/1001 run_case beat_launch
for fps in 30 60 120 240; do
    REPLAY_ROOTS_FPS=$fps run_case replay_roots
done
SLOW_STRICT_BUSY=1 SLOW_SECONDS=20 \
  SLOW_CASES="sync:2:1:4 all:2:1:4 healthy:50:1 healthy:100:1" run_case slow_disk
```

### Live behavior

| Area | Check and observation | Boundary |
| --- | --- | --- |
| IN-027 | `trigger_daemon` twice stopped the feedback cycle after six takes. Program went 2, 1, 2, 1, 2, 1. The viewer could not start it. | Controlled cue and script timers |
| SW-018 | `precompose_daemon` compared a marked scene to its twin, picture for picture. A separate run observed at most 7 MiB retained, falling to zero after returning to Auto. | Synthetic sources |
| OR-012, OR-013 | `replay_roots` checked eight camera sequences at 30, 60, 120 and 240 fps for five seconds at each rate. Every camera retained 150, 300, 600 or 1,200 numbered pictures and the capture retained 240,000 four-channel samples per channel. A later 30 fps run covered 20 bins and 21 clips, playback past entry 16 and recovery after SIGKILL with reversed grants. | 64×48, distinct directories on one filesystem |
| RC-012 | Two 20 s rounds of each slow-disk case had no late or skipped media frames during injected stalls. All four reopens recovered their expected revisions. The slowest healthy 100/s response reached 379.3 ms. | Control latency still varies under load |
| RC-007, RC-014 | Three `web_daemon_http` and three `web_tally_chromium` runs covered 360 cuts. `web_room_show` ran for 180 s with 37 cuts, median 12 ms. | Single-machine browser clients |
| AU-006 | `plugin_daemon` killed the approved audio worker ten times. All ten bypasses and recoveries appeared in the recording, with continuous audio on the unaffected strip. | Reference plug-in, stereo |
| AU-008 | `FM_RUNS=1 run_case intercom_daemon` passed 43 checks. Program contained no measured intercom sound over 68 s. `FM_RTC_RUNS=1 run_case rtc_mute` measured at most 77 ms to silence at the browser, against 150 ms. | PulseAudio virtual devices |
| VJ-001, VJ-002 | `effects_helper` compared 24 pictures each from a selected FFGL effect and a selected ISF shader. Four slots delivered 48 tagged replies across a source, mixer, effect and transition. One first shader draw took 141 ms and restarted warm-up. | Test fixtures, software Mesa llvmpipe |
| VJ-001 | The independent scanner loaded seven test files. A stalled initializer timed out. It refused a link, an unapproved image and a broken shader. One worker finished 12 pictures in 13,194 µs alongside a 2,000,064 µs hang. Three child exits triggered backoff and disable. Manual release and warm-up restored service. | `effects_helper` on Linux with local fixtures |
| VJ-002 | Two live shader replacements succeeded. A bad line, an unapproved image and a corrupt image all left the previous program drawing the expected pixels. | The probe used a generated PNG, normalized controls and software rendering |
| VJ-003 | `beat_launch` recorded all four launches at the computed frames. Maximum timestamp error was 0.0100 frames over 381 frames at 30 fps and 0.0150 over 382 frames at 30000/1001. | Internal tempo at 103.125 BPM |
| VJ-004, VJ-006 | `modulation_daemon` restarted with two saved layer routes and one analyzer. Each of 212 Program-driven pictures at 30000/1001 and 422 strip-driven pictures at 60000/1001 matched the expected levels from the corresponding WAV block to within one code value. Last sampled analysis and route costs were 14 and 7 µs. Base opacity and revision did not move. | 320×180 FFV1, no sustained load measurement |
| VJ-005 | `clip_grid` hit two launches on their expected frames in a 166-frame FFV1 recording. Maximum timestamp error was 0.0100 frames. A closed last movie preserved both layers. The crossfade endpoints, midpoint and saved cells passed. No active voice survived reopen. | 30 fps, generated media |
| VJ-007 | `daemon_modes` restarted two saved panels. Only the selected one showed the warped calibration grid. | Diagnostic displays, no optical measurement |
| VJ-008 | `lighting` checked ArtDmx and E1.31 from a separate sender and receiver. Both ports passed a learned mute, 16-bit level, source priority, takeover, blackout on loss and shutdown, and recovery. Invalid traffic caused no late or skipped frames. | Linux loopback only |

### Scope of the latest pass

The Linux runs stopped on 27 December at 07:09 UTC. There is no final
verdict for the one-hour beat run, two-hour mixed-media run, four-hour
growing recording, the latest release build or its queued daemon tests.
The earlier completed runs above still describe their respective revisions.
The separate Mac renderer checks covered mismatched input IDs and sizes,
a skipped tick, a changed generation, stale and malformed replies,
same-frame reuse, dry fallback and synchronized audio. All 17 selected
renderer, modulation and precomposition tests passed. The integrated
`visual_plugins` recording remains to be verified.

The independent FMPI test, `python3 -I -B tools/e2e/plugin_abi_test.py`,
passed on macOS using synthetic bytes. It checks a 37-sample delay,
state changes, stream ordering and truncation. The extended
`plugin_daemon` recording with this worker remains to be verified.

### Mac checks after the Linux stop

These were serial, low-priority Blood 0.0.23 checks and focused tests in
private workspaces with the checkout's package lock. The workspaces kept
the selected packages and their dependencies, with just the manifest and
namespace for unrelated packages. There was no product build.

- The native FMPI author API passed both tests, including fragmented
  input, malformed samples and a refused setup that left the last
  processor intact. Peak resident memory was 487 MiB.
- The VM passed six HAP planning and clip-deck cases. All five additional
  native HAP importer cases passed with a simulated filesystem and child,
  including cancellation, verified publication and concurrent changes.
  These checks did not run a codec.
- A subsequent native run with `FM_HAP_NATIVE=1 FM_REQUIRE_FFMPEG=1`
  passed all thirteen HAP import cases. Six-frame HAP, HAP Alpha and
  HAP Q clips kept their packets, frame times and alpha through stream
  copy, a loop and two seeks. Cancellation and a bad fourth frame left
  the originals alone. FFmpeg 9.1 on this Mac lacks a HAP encoder. The
  PNG conversion test verified clean refusal. Repeat with an encoder
  and `FM_REQUIRE_HAP_ENCODER=1` to require successful conversion.
- Eighteen native video tests passed, including portrait layouts
  at two output sizes, exact cached seeks, alpha, modulation,
  missing local grants and same-moment fallback. Peak resident memory
  was 731 MiB. This run preceded the dedicated generator and fade routes.
- Fourteen native audio, tempo, capacity and Linux counter tests passed
  at 730 MiB peak. A project bus with effects and no physical destination
  was audible to the meter. A tapped mix-minus output still received its
  own signal. The GPU readings came from simulated Linux files.
- Six more video cases passed on the VM with a 936 MiB peak. They
  covered the approved mixer, paired fallback, shared payloads and
  clipping at extreme sizes. Two native notification adapter tests
  passed with the adapter off, without requesting OS permission.
- Four MIDI control surface checks passed on the VM, including direct
  visual button binding, the first rising edge, missing permission,
  out-of-range addresses and discarding the old queue on unplug.
- The VM passed 18 protocol cases and two engine cases for the new
  controls and cue recall. Six native script cases passed, including
  delayed retry, capability checks, unsupported calls and WASM manifests.
- Two native gamepad cases passed with no active device. These check
  the disabled state and validation of a complete controller sample.
- Eight native I/O tests and eight native desktop-helper tests passed.
  They exercised the new named PipeWire video lane, ordinary virtual
  devices, exact negotiation, cropped pixels, transparent fitting, a
  blocked reader, source timeout and legacy camera pacing. The PipeWire
  test used in-memory records. The GStreamer judge's
  `python3 -I -B tools/e2e/pipewire_texture.py --self-test` passed on
  synthetic pictures. The actual Linux `pipewire_texture.sh` run with
  the daemon, graph and both independent processes remains open.
- Thirteen native layer and scene modulation cases passed. They covered
  masks, crop, matte, grade, key, effects, stable ordering, invalidation,
  device slot assignment and stale offsets. The extended recording
  judge ran on synthetic media. Its new brightness patch still needs
  a real recording.
- Thirteen statistics and browser-control cases passed. No browser or
  external page was opened by these unit tests.
- Six native compositor cases passed. Slides, zoom, merge and hard
  wipes matched the scalar renderer on individual rows. Two light
  wrap cases matched the independent whole-picture path, including
  partial opacity and edge clamping. The VM also passed the existing
  floating-point transition property with three seeds.
- Seven focused Metal tests passed at 399 MiB peak. They included 18
  comparisons of one-pass RGBA32F light wrap and over at 31×17, invalid
  layouts and a disabled device. See the [Metal checks](CERTIFICATION.md#14-metal)
  for tolerances. Neither a sustained run nor a 4K benchmark was done.
- All seven synthetic cases of `python3 -B tools/e2e/visual_plugins_test.py`
  passed. The judge detects stale or early pictures, bad audio extent or
  alignment, incorrect mixer halves, wrong progress and failed endpoint
  handoff. The recall test rejects swaps, missed values and changes
  to unrelated routes. The real worker recording is a separate test.
- All seven synthetic SW-012 cases passed with
  `python3 -B tools/e2e/output_routes_tests.py`. These exercise the
  counter, independent tiles, overlay isolation and audio judge. No
  daemon, card or recorder ran in this check. The hour on four
  synchronized physical outputs remains open (3.2 step 10).

- Five native live-renderer tests passed, including the Metal light
  wrap path, deep keying and the device-disabled path. The later
  geometry changes require another run.
- The Mac WebKit card and two helper component tests passed in a
  targeted native process at 682 MiB peak. The card used no URL or
  external media. See [the WebKit procedure](CERTIFICATION.md#17-the-webkit-helper).
- The interpreter passed 22 camera and ISO timecode cases. It
  declined one host filesystem case. All five selected native cases
  passed, including the failed manifest write and four camera cases.
  These cover compact runs, discontinuities, split and repaired
  files and a live delay. No physical camera supplied labels.
- All 14 selected native desktop helper and device cases passed after
  adding node identity and link checks. These are simulated PipeWire
  events. A second change sharing the channel converter came later.
- The seven synthetic cases in `tools/e2e/texture_capacity_tests.py`
  passed. The HAP readers, real recording and six-layer 1080p60
  prediction trial have not run.
- Local FFmpeg encoded and decoded one 320×180 synthetic picture each
  in FFV1 level 3 and DNxHR HQ in Matroska. FFprobe reported limited
  BT.709, 8-bit 4:2:2 and stereo 48 kHz PCM24. This checks the codecs
  available on this Mac, independently of FreeMix recording.

- A native run of the own-window probe on the M5 identified the
  green card at 918 ms and blue at 209 ms on generation 1. Resize
  took 821 ms with one reopen. The fresh 48×24 crop took 827 ms.
  The closed check finished at 907 ms including the 550 ms hold.
  Each time is relative to that step. No old picture or later
  generation appeared after close. The initial runs exposed a
  desktop preflight on the wrong path and a closed card that stayed
  hidden. The last run used a close notification bound to that
  window. No other app, desktop, cursor or sound was captured.
- Eighteen native live-sink tests passed, including a frozen writer,
  short writes on a peer, exact resumed byte order, encoder deadlines
  and an exited process with an open pipe. The under-1 ms real
  `stream_blocked.sh` target remains unmeasured on this change.
- Eight native device and DeckLink tests passed with simulated cards
  and FFmpeg listings. Two desktop cases used the same SIMD conversion
  on named nodes and virtual camera pictures. Five VM tests passed for
  the HAP rehearsal and capacity estimate, including stale measurements.
- Seven linear motion and five 8-bit motion tests passed. The sparse
  XY maps matched direct per-pixel evaluation. For five 8-bit moves
  the banded and scalar paths agreed across four sizes, six progress
  fractions and three band heights. Both now use the same camera.
- In a separate codec experiment FFmpeg 9.1 wrote 18 frames of
  320×180 at 30 fps per editing format, with 250 ms cluster limits
  and packet flushing. There was one cluster per frame. A cut before
  or partway through the last cluster left 17 pictures with all
  pixels and timestamps identical to the full file's first 17.
  These are synthetic file truncations, without a power failure.

- A second native run used the checked-in own-window test and
  `FM_TEST_OWN_WINDOW=1`. All four selected cases passed. The five
  elapsed times were 780, 207, 796, 797 and 680 ms respectively.
  After close the state was `TargetGone { returns: false }`.
- Nine native Metal tests and seven live-renderer tests passed. At
  37×19 the twelve Fly and CrossZoom comparisons met the RGB and
  alpha limits in [sitting 1.4](CERTIFICATION.md#metal-compositor).
  Live cases covered disabled GPU, endpoints, overlays, faint light
  and CPU fallback. The largest compiler run peaked at 1,234 MiB.
- Three native sink tests passed with `FM_REQUIRE_FFMPEG=1`, including
  320×180 FFV1 and DNxHR HQ recordings through rotation. FFprobe
  checked the profile, limited-range BT.709, picture timestamps,
  keyframes, PCM24 sound and a readable prefix.
- Nine feedback and control surface cases passed in the interpreter.
  A local OSC refresh continued independently of MIDI traffic, and a
  change due on a refresh was sent once.

- Five GPIO cases passed using a simulated bank and real surface
  message bytes. A recorded Linux UVC conversation failed when the
  simulated reader used Linux errno 11 after the last recorded reply.
  Using the host's EAGAIN at that point passed the native replay with
  the recorded request and reply bytes unchanged.
- Three CPU key and mask tests passed, including a separate full-plane
  reference and the bounded scratch implementation. The first Metal
  attempt had a symbol named `level` that collided with a shader type.
  After renaming it, all nine selected native tests passed. The 60 new
  cases used two buffers across sizes and agreed byte for byte.
- Nine live renderer tests passed, including one upload for crop, key
  and effects, and a fallback with the GPU disabled. P210 ramps for SDR,
  HLG and PQ reached the recording converter with at least 860 of 877
  levels in P010, within one code. The 14 ISO group and depth tests
  passed with simulated encoders. The extended daemon trial is pending.
- The pure recorder transition test passed for a Stop and Start between
  pictures as well as an idempotent Start on a running recorder.

- All six focused recorder cases passed with `FM_REQUIRE_FFMPEG=1`
  and FFmpeg 9.1. The initial MPEG-2 rotation had shifted picture
  timestamps. Giving each intra frame its presentation time as the
  decode time and splitting PCM on picture boundaries fixed the
  mismatch. Each rotated file was decoded independently. FFV1,
  DNxHR HQ and MPEG-2 kept all 30 and 6 pictures with zero initial
  video timestamps and a stereo click at sample 4,800. At 30000/1001
  the two MPEG-2 files kept 48,048 and 9,609 samples per channel.
  Each click started at 4,804. Each codec also retained a decodable
  first cluster in the truncated 18-frame test.
- Five CPU compositor cases passed. The banded box mean and the
  minimum and maximum filters matched independent direct sums and
  searches on 1×1, 3×15, 37×19 and 79×67 images. The twelve radii
  ranged from 0 through 80. An eight-pixel erosion or expansion
  covered the same window in three pairs of passes.
- Eleven native OMT worker cases passed, including an old decode
  completing across reconnect, malformed pictures and missing audio.
  Seven replay storage cases passed separately, including packet
  identity, four channels and recovery of whole pairs. These used
  local fixtures. The extended fractional-rate case was added later.
- Seven native desktop and device checks passed with simulated GPIO,
  including suspended input and broken writes. The interpreter passed
  twenty surface and feedback cases including independent refresh,
  a constantly changing first bank and extreme numeric ranges.
  It refused the fader burst case at its byte limit. A later native run
  passed all thirteen selected surface cases, including that burst and
  independent traffic on the two CDJ ports.
- All nine selected native replay storage cases passed, including the
  fractional clock and a 240 fps gap. Eight Python tests of the VMX
  judge passed on generated packets and files. Altered video and PCM
  with valid checksums still failed comparison. The test of a repaired
  prefix used a simulated result. No actual crash recovery or native
  decode is established by those eight tests.
- Thirteen native live delay cases and four font positioning and
  variation cases passed. Three focused CPU key tests also passed.
- Fifteen selected interpreter cases for device and PTZ handling
  passed, including P010 packet sizes and signed UVC controls.
  Six PTZ service cases required native execution.

- The Mac verifier exported 10,718 messages. Both English and Spanish
  passed the verifier and GNU gettext's `msgfmt --check` with 10,718
  translations. Arabic passed with 9,080, of which 6,573 were in Studio.
  Gettext warned that the files lacked revision date, translator and
  language team headers. There has been no linguistic sign-off.

### Final local checks

- Nineteen native adapter cases passed, including nonblocking reads and
  writes on anonymous pipes, a closed reader and bounded drain time.
  Thirteen texture cases passed with local data. No live desktop graph
  was used.
- Both focused Mac adapter tests passed. The Metal case uploaded a
  private 37×19 texture, read raw BGRA bytes and checked orientation,
  straight alpha, opaque margins and resized RGBA output. The other
  checked frame pacing and size limits. No Syphon framework or other
  application participated. Verify the real reader and writer in
  [VJ-010](LIVE-VISUALS.md#syphon-on-macos).
- All five CI tooling suites passed after correcting the macOS layout
  and allowing the jobserver test to bind its loopback socket. Two
  platform checks were skipped. The replay, texture capacity, output
  routing and PipeWire audio judges passed 27 offline tests in all.
- Eight native clock and resampler tests and eleven source and
  screen audio tests passed. These used local fixtures.
- The latest scoped live video source check passed. The first optional
  native rerun was stopped to limit Mac load. The retry hit the memory
  cutoff. Earlier comparisons do not certify the final renderer.

### Sustained load and failures

- A ten-minute 720p30 mixed run passed the 16 checks in `soak_show`.
  The daemon had 38 then 37 threads, no zombie children and RSS growth
  of 28.5 MiB. No marker exceeded 20 ms. This development run included
  a pipe experiment that was subsequently removed.
- The eight-vCPU 1080p30 CPU runs of `perf_show` missed the sustained
  frame budget. In one 60-second comparison the layered scene's median
  fell from 117.8 to 55.3 ms. It still skipped 788 frames. The base case
  had no late or skipped frames but repeated 19 pictures. Do not infer
  Profile A performance from a short GPU timing or a smaller show.
- A 30-second 1080p30 delay run after the movie-loop changes delivered
  900 frames with no late, skipped or repeated pictures. Independent
  multi-file playback still repeated frames near some loop points.
- Chromium's two-guest and screen-sharing stories passed on loopback.
  Firefox joined the room but closed the media connection on both
  loopback and an internal Docker network. The return picture and sound
  across browsers still require a passing run.
- An initial `schedule_restart` run failed. A repeat captured all 101
  beeps within −17 to +13 ms. An `automix_daemon` run had 1,090 late
  and 487 skipped frames. Retain those failures when planning load tests.
- The Mac's targeted Metal tests matched CPU bytes over 384 effect
  combinations. A layered 1080p scene measured a 10.7 ms median. Another
  run had a 55 ms peak. See [the Mac sitting](CERTIFICATION.md#14-metal)
  for the hardware work still required.
