# Baseline show runbook (Roadmap Step 1.3)

This runbook executes and records the roadmap's baseline show: two 1080p60
sources with audio, Preview/Program, cuts and fades, one program recording
and one stream for 30 minutes, measured first with the daemon alone and then
with the egui `freemix-studio` attached. It produces evidence; it does not
certify a capability profile. The later pass thresholds in
[`testing-and-performance.md`](../spec/testing-and-performance.md) and the
roadmap's Step 5 are: zero audio gaps, zero application-caused drops after
warm-up, no sustained A/V offset above 20 ms, and bounded memory over the
run. The four-hour Profile A workload in `testing-and-performance.md` is a
separate exercise and is not replaced by this 30-minute show.

The source of truth for each metric is named in the tables below. Nothing in
this runbook assumes a metric exists that the current tree does not export;
where a requested metric has no direct source, that is called out explicitly.

## 1. Named host and workload

Run on one named host and record its identity with every gate and result.

| Field | Baseline host |
|---|---|
| Logical host name | `studio-macos-m5` |
| Hostname / model | `Juans-MacBook-Air.local`, MacBook Air `Mac17,3` |
| OS / kernel | macOS 27.3 (build `26C62`), `Darwin 27.3.0 arm64` |
| CPU / GPU | Apple M5, 10 CPU cores (4 performance, 6 efficiency), 8-core GPU, 16 GB unified memory |
| GPU API / driver | Metal 4 (the daemon reports `gpu_backend` and `gpu_adapter` in `FREEMIXD_TELEMETRY`) |
| Display | built-in Liquid Retina, 2560×1664 |
| Toolchain | Rust/Cargo 1.97.0 (`rust-toolchain.toml`), Xcode Command Line Tools, FFmpeg/ffprobe 9.1 (Homebrew, with `libx264`) |

Rules for the run:

- Run on AC power, with system/display/disk sleep disabled (`caffeinate`), no
  other interactive applications, and no battery/thermal throttling. Record
  `pmset -g batt` before and after.
- Check out an exact commit. If the worktree is dirty, record both the base
  commit and `git diff | shasum -a 256`; such a run is pre-commit evidence,
  not a clean-commit claim. The roadmap requires commit, OS, device, driver,
  workload, commands, skips and results with each gate.
- Keep all generated evidence outside the repository, for example under
  `$HOME/freemix-baseline/studio-macos-m5/<UTC-run-id>/`.
- The show format is created at exactly 1920×1080 at 60/1 using
  `freemix-cli settings-export` / `settings-import --apply` (the stock
  `new` default is 1920×1080 at 60000/1001).
- Sources are two deterministic 1080p60 MPEG-TS-over-UDP senders with audio
  (MPEG-2 video + MP2 stereo, 440 Hz / 880 Hz), with a full-frame white flash
  and a 50 ms amplitude step every 10 seconds for output-timeline checks.
  This is a repeatable loopback source fixture, not a claim about a physical
  SDI/camera input. If physical capture devices are used instead, record
  their model/driver and substitute them in the show authoring section.

The workload has two measured phases, each with a fresh project bundle:

- **Phase A — daemon alone:** fresh daemon, recording and HLS stream running
  for 30 minutes; no Studio attached. Only one-shot CLI commands, the status
  bundle sampler and memory sampler run against it.
- **Phase B — egui attached:** identical fresh show, daemon, recording,
  stream and 30-minute transition script, with `freemix-studio` connected to
  the existing daemon for the whole measured run. Do not build Studio with
  `capture-meter-signal`; that feature injects synthetic audio meters and is
  not part of the baseline.

The transition script performs 120 transitions at a 15-second cadence:
alternating 60 cuts and 60 fades of 30 frames (0.5 s at 60 fps), each after
a `remote-preview` of the other input. Program and Preview start on inputs
`11` (Camera B) and `10` (Camera A); each take swaps Program and Preview.

### Requested metric-to-source map

| Requested metric | Real source in this tree | What it actually means / caveat |
|---|---|---|
| Frame p50/p95/p99/max | `FREEMIXD_PACING_TRACE` (stderr, one record at shutdown, `apps/freemixd/src/pacing_trace.rs`), raw per-frame `lateness_us:realize_us:loop_cpu_us:queued_us[:c]`; aggregate `FREEMIXD_TELEMETRY` v4 `host_lateness_p50_ms/p95_ms/p99_ms`; support-bundle `metric frame.host_lateness_ms histogram ... min= max= p50= p95= p99=` | Lateness is host wake-up time past the pacer deadline immediately before realization, not capture, glass-to-glass or display latency. Pacing trace gives exact p50/p95/p99/max for the whole run; split first 2 s (startup/warm-up) from the remainder. Telemetry's histogram keeps only part of the run; the pacing trace keeps every frame up to one hour. |
| Late and dropped frames | Pacing trace lateness count (`> 1 frame` = 16.67 ms at 60 fps); statistics `frame.late_total` / `frame.late_ratio` (`crates/services/fm-daemon-statistics/src/statistics.rs`, late = lateness reaching half a frame); telemetry `camera_frames_received`, `camera_frames_ingested`, `camera_native_dropped`, `camera_queue_dropped`, `stream_pairs_dropped_total`, `presentation_dropped`; metrics `frame.dropped_total`, `camera.frames_dropped_total`, `stream.dropped_pairs_total`; `remote-input-stream-status` `dropped_frames` and `late_frames`; source sync `picture_drops` / `picture_repeats` | `frame.dropped_total` is stream A/V pairs refused at admission plus display-output frames dropped. `presentation_*` is active only for a presenter/display output; it is false in headless mode. |
| Audio gaps | Telemetry `audio_sink_dropped`, `audio_source_stalls`, `audio_sink_depth`, `audio_sink_peak_depth`, `audio_leading_silence_samples`, `audio_eos_padding_blocks`; metrics `audio.sink_dropped_total`, `audio.source_stalls_total`; `remote-diagnostics` / `FREEMIXD_SOURCE_SYNC` live-source `underruns`, `overruns`, `resyncs`; decoded `program.wav` sidecar through `ffmpeg silencedetect` and full decode | No single “audio gap” counter exists. Combine the counter deltas with decoded WAV timeline checks. The generated sources are continuous tones, so any sustained silence interval in the WAV (apart from the very beginning/end of the segment) is an audible gap. |
| A/V offset | No direct daemon field. Use `remote-diagnostics` `SourceSync(...)` / `FREEMIXD_SOURCE_SYNC` (`drift_ppm`, `correction_ppm`, `buffer_ms`, `target_ms`, `resyncs`, `underruns`, `overruns`, `picture_drops`, `picture_repeats`), plus decoded MP4 packet timeline (`ffprobe` first/last PTS and duration for `v:0` and `a:0`) and WAV duration; optional flash/amplitude marker check on decoded output | Container start/end offset includes encoder/muxer priming and is not source-to-glass latency. Live source sync telemetry reports each source clock loop's estimate and corrections. There is no direct daemon A/V offset metric; the roadmap's 20 ms sustained-offset threshold must be assessed from the decoded timeline, sync drift/correction, and marker check. |
| Command-to-realization latency | `freemix-cli remote-preview` / `remote-cut` / `remote-fade` waits for the command result, durable `Event`, and `RuntimeEvent` realization (`apps/freemix-cli/src/remote.rs`); the workload script times each CLI invocation end to end. Pacing trace marks every frame where a command was realized with the `:c` suffix; separately, `native_pacing`'s ignored measurement prints a protocol session's cut round trip | The CLI wall time includes process start, handshake, command wait, and status printing. The daemon exports no timestamp for “command received → RuntimeEvent”; the pacing trace's `:c` frames report frame lateness and realization duration, not receipt-to-realization time. Record both and label the CLI number as end-to-end. |
| GPU readback time | No dedicated readback timer in the current daemon. Timestamped fullscreen render-pass time is `gpu.pass_ms` histogram in the support bundle and `gpu_pass_p50_ms/p95_ms/p99_ms` in `FREEMIXD_TELEMETRY` when `gpu_timing=Supported`; pacing trace `realize_us` includes the synchronous Program readback work; monitor tap counters (`monitor_frames_*`, `preview_monitor_frames_*`) show tap readbacks/encodes and skips | `gpu.pass_ms` is GPU render-pass time only: it excludes uploads, readbacks, queue wait, presentation and scanout. Exact GPU readback duration is **not instrumented** in this build; report it as unavailable and record the `gpu.pass_ms`/pacing-realize/tap-skip proxies. A device timestamp/trace or a future readback metric is required for a direct number. |
| Memory | External `ps -o rss=,vsz=,pcpu=,etime= -p <pid>` sampling of the daemon (and Studio in Phase B), plus `host.txt` | The daemon has no RSS/memory gauge. `ps` RSS is KiB on macOS. GPU memory is not exposed. Record min/max/end and delta over the 30 minutes. |
| Queue depths | `FREEMIXD_TELEMETRY`: `audio_sink_depth`/`audio_sink_peak_depth`, `audio_observed_peak_retained_*`, `camera_queue_depth`/`camera_queue_peak_depth`, `presentation_pending_depth`/`presentation_peak_pending_depth`, `recorder_outstanding_pairs`/`recorder_observed_peak_outstanding_pairs`, `recorder_retained_bytes`/`recorder_observed_peak_retained_bytes`, `gpu_samples_pending`; support-bundle statistics metrics `recorder.outstanding_pairs`, `recorder.retained_bytes`, `encoder.outstanding_pairs`, `encoder.capacity_pairs`, `encoder.queue_utilization`, `audio.sink_depth`, `audio.retained_bytes`, `stream.dropped_pairs_total`, `camera.frames_dropped_total`, `control.subscribers` | Statistics are sampled about once per second (`STATISTICS_INTERVAL`). The support bundle is the token-guarded `GET /v1/support-bundle` of the status listener (`crates/services/fm-daemon-status/src/status_listener.rs`), with an `fm-statistics-v1` section. |
| Readiness / liveness | stdout `FREEMIXD_READY\tv=1\taddress=...\tproject_id=...` and `FREEMIXD_STATUS_READY\tv=1\taddress=...` (`apps/freemixd/src/serve.rs`); status listener `GET /healthz` and `GET /readyz`; `/v1/support-bundle` (Bearer `FREEMIXD_STATUS_TOKEN`) | `/healthz` and `/readyz` are unauthenticated loopback probes. `/readyz` requires readiness `ready`, health `healthy`, and a live control loop. The support bundle returns 200 only when ready. |
| Output health / recording | `FREEMIXD_RECORDER` (one report per segment per slot, `apps/freemixd/src/main.rs`), `FREEMIXD_RECORDER_SESSION`, `FREEMIXD_STREAM` (one final record per target, `apps/freemixd/src/native_stream_targets.rs`), `remote-streams` live status, `remote-status`, `FREEMIXD_ALERT` | Shutdown emits final recorder/stream/telemetry/pacing records on stderr after graceful `SIGTERM`. Do not kill the daemon to end a measured phase; use `remote-stream-stop`, `remote-record-stop`, then `SIGTERM`. |

## 2. Environment and gate record

Run from the repository root for gate commands; keep generated artifacts in
`$RUN`. Define the common paths in one shell:

```sh
REPO="$PWD"
HOST_ID="studio-macos-m5"
BASELINE_ROOT="$HOME/freemix-baseline/$HOST_ID"
RUN="$BASELINE_ROOT/$(date -u +%Y%m%dT%H%M%SZ)"
mkdir -p "$RUN/recording" "$RUN/hls" "$RUN/logs"
CLI="$REPO/target/release/freemix-cli"
DAEMON="$REPO/target/release/freemixd"
STUDIO="$REPO/target/release/freemix-studio"
STATUS_TOKEN="$(python3 -c 'import secrets; print(secrets.token_hex(24))')"
```

Capture host identity and commit exactly:

```sh
{
  date -u +%Y-%m-%dT%H:%M:%SZ
  echo "commit=$(git rev-parse HEAD)"
  echo "status_begin"
  git status --porcelain
  echo "status_end"
  echo "diff_sha256=$(git diff | shasum -a 256 | awk '{print $1}')"
  sw_vers
  uname -srm
  sysctl -n hw.model hw.memsize hw.ncpu
  rustc --version
  cargo --version
  ffmpeg -version | head -3
  ffprobe -version | head -1
  pmset -g batt
  system_profiler SPHardwareDataType SPDisplaysDataType
} | tee "$RUN/host.txt"
```

Start a wake assertion for the whole run (remember its PID and kill it at the
end):

```sh
caffeinate -dimsu & echo $! > "$RUN/caffeinate.pid"
```

Build the release binaries used by the show and Studio:

```sh
cargo build --release -p freemix-cli
cargo build --release -p freemixd --features native-media
cargo build --release -p freemix-studio
```

Run policy gates and the designated native acceptance set. Do **not** pass
`--lenient` on the named host: `xtask parity run` applies each ledger
command's `FM_REQUIRE_*` variables, so absent FFmpeg/GPU/native media fail,
and platform-gated targets appear as explicit `SKIP` lines. Save the raw
report using the schema in [parity-evidence](parity-evidence.md), adding
`device`, `driver`, and `workload` header lines where applicable.

```sh
cargo run --quiet -p xtask -- parity check
cargo run --quiet -p xtask -- deps check
cargo run --quiet -p xtask -- matrix check

features="IN-015 IN-026 SW-001 SW-002 OR-003 OR-006 AU-004 RC-015"
cargo run --quiet -p xtask -- parity run $features \
  | tee "$RUN/parity-run-$(git rev-parse --short HEAD)-designated.txt"
```

The selected rows cover the native network-stream input (`IN-015`), input
lifecycle (`IN-026`), Preview/Program + transitions (`SW-001`, `SW-002`),
fault-tolerant recording (`OR-003`), stream targets (`OR-006`), source sync
(`AU-004`) and statistics/alerts/support bundle (`RC-015`). Record the
commit, host OS, device/driver, workload, exact commands, skip lines and
results with this gate.

Run the existing native diagnostics as pre-flight evidence. These are
**diagnostics, not the baseline**: `native_pacing`'s startup gate checks
recorder/stream startup; its ignored measurement runs 25 seconds at 64×48
25 fps with two HLS streams and about 7.5 cuts/s from two sessions;
`native_soak` runs 60 seconds with two 64×48 25 fps generated inputs, silent
audio, and explicitly omits cameras, title, browser, two-box scene and
stream (it prints `classification=diagnostic-not-certification`).

```sh
FM_REQUIRE_NATIVE_MEDIA=1 FM_REQUIRE_FFMPEG=1 \
FREEMIXD_PACING_BINARY="$DAEMON" \
cargo test -p freemixd --features native-media --test native_pacing \
  recorder_and_stream_startup_never_make_program_frames_late -- --exact --nocapture \
  | tee "$RUN/native-pacing-startup-gate.txt"

FM_REQUIRE_NATIVE_MEDIA=1 FM_REQUIRE_FFMPEG=1 \
FREEMIXD_PACING_BINARY="$DAEMON" \
cargo test -p freemixd --features native-media --test native_pacing \
  measure_program_pacing_while_recording_streaming_and_cutting \
  -- --ignored --exact --nocapture \
  | tee "$RUN/native-pacing-measurement.txt"

FM_REQUIRE_NATIVE_MEDIA=1 FM_REQUIRE_FFMPEG=1 \
cargo test -p freemixd --test native_soak --all-features -- --ignored --nocapture \
  | tee "$RUN/native-soak-diagnostic.txt"
```

`native_pacing`'s ignored measurement prints p50/p95/p99/max Program frame
lateness, command-frame vs idle-frame summaries, a `cut round trip` line
(send → protocol command result in a test session), and the GPU adapter and
backend. Keep it as diagnostic context for the 30-minute run.

## 3. Author the show (fresh bundle for each phase)

Repeat sections 3–7 twice with a fresh `$RUN` and show bundle: first Phase A
(no Studio), then Phase B (include section 4.4). The project
gets two network-stream inputs (IDs `10`, `11`), a Program-feed input (`8`)
inside a Program scene (`100`) feeding output `1`, one HLS stream target
(`1`), and one recorder slot (configured at daemon start, desired state
started at runtime).

> **Native startup note:** `InputKind::MixFeed` (Program/Preview feed) resolves
> to a silent retained placeholder in `resolve_native_sources` so its audio
> strip and native feed scene plan start correctly; `InputKind::Alias` inputs
> are still refused at startup and are not used by this runbook.

```sh
SHOW="$RUN/show.freemix"

"$CLI" new "$SHOW" --name "Baseline Show Step 1.3"
"$CLI" settings-export "$SHOW" "$RUN/settings.json"
python3 - "$RUN/settings.json" <<'PY'
import json, sys
path = sys.argv[1]
with open(path) as f:
    doc = json.load(f)
entries = doc["entries"]
entries["format.frame_rate.numerator"]["integer"] = 60
entries["format.frame_rate.denominator"]["integer"] = 1
with open(path, "w") as f:
    json.dump(doc, f, indent=2)
    f.write("\n")
PY
"$CLI" settings-import "$SHOW" "$RUN/settings.json" --apply | tee "$RUN/settings-import.txt"

"$CLI" input-add-stream "$SHOW" 10 "Camera A" "udp://127.0.0.1:17591" \
  --jitter-ms 200 --timeout-ms 1000 --backoff-min-ms 200 --backoff-max-ms 1000 \
  --stall black --give-up never
"$CLI" input-add-stream "$SHOW" 11 "Camera B" "udp://127.0.0.1:17592" \
  --jitter-ms 200 --timeout-ms 1000 --backoff-min-ms 200 --backoff-max-ms 1000 \
  --stall black --give-up never

# Move the main mix off the default simulated inputs 1/2, then remove them.
"$CLI" preview "$SHOW" 10
"$CLI" cut "$SHOW"
"$CLI" preview "$SHOW" 11
"$CLI" cut "$SHOW"
"$CLI" input-remove "$SHOW" 1
"$CLI" input-remove "$SHOW" 2

# Program feed -> scene 100 -> output 1; stream target 1 writes local HLS.
"$CLI" mix-feed-input-add "$SHOW" 8 "Program Feed" program
"$CLI" scene-input-add "$SHOW" 7 100 "Program Scene"
"$CLI" scene-layer-add "$SHOW" 100 8 0 "Program"
"$CLI" scene-layer-geometry "$SHOW" 100 0 0 0 1920 1080 0
"$CLI" audio-bus-add "$SHOW" 1 "Program Bus"
"$CLI" output-add "$SHOW" 1 100 1 "Program Output"
"$CLI" output-startup "$SHOW" 1 reconcile-desired-state
"$CLI" stream-add "$SHOW" 1 1 "hls://$RUN/hls" "Program HLS" \
  --startup stopped --video-bitrate-kbps 8000

"$CLI" inputs "$SHOW" > "$RUN/show-inputs.txt"
"$CLI" outputs "$SHOW" > "$RUN/show-outputs.txt"
"$CLI" streams "$SHOW" > "$RUN/show-streams.txt"
"$CLI" status "$SHOW" | tee "$RUN/show-status-before-daemon.txt"
```

Expected setup sanity: inputs `7` (scene), `8` (Program mix feed), `10` and
`11` (network streams); Program `11`, Preview `10`; stream target `1`
configured `desired=false` until started at runtime. If `input-remove 1` or
`2` fails, do not continue: it means a runtime reference was not moved to
`10`/`11`.

## 4. Start sources, daemon, readiness and capture

### 4.1 Two 1080p60 sources with audio

Each sender is real-time (`-re`), 1920×1080 at 60/1, MPEG-2 video, stereo
MP2 audio at 48 kHz, UDP MPEG-TS with 1316-byte packets. Every 10 s the
video has a one-frame full-white flash in its own cadence (`n % 600 == 0`)
and the continuous tone (`440 Hz` for A, `880 Hz` for B) steps from 0.25 to
full amplitude for 50 ms. This keeps audio continuous (so `silencedetect`
finds real gaps) while giving optional A/V markers.

```sh
ffmpeg -nostdin -hide_banner -loglevel error -re \
  -f lavfi -i "testsrc2=size=1920x1080:rate=60:duration=2400" \
  -re -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=2400" \
  -vf "drawbox=x=0:y=0:w=iw:h=ih:color=white:t=fill:enable='eq(mod(n\,600)\,0)'" \
  -af "volume=volume='if(lt(mod(t\,10)\,0.05)\,1\,0.25)':eval=frame" \
  -c:v mpeg2video -b:v 20M -minrate 20M -maxrate 20M -bufsize 4M -g 60 -threads 2 \
  -c:a mp2 -b:a 192k -ar 48000 -ac 2 \
  -f mpegts "udp://127.0.0.1:17591?pkt_size=1316" \
  > "$RUN/source-a.log" 2>&1 &
echo $! > "$RUN/source-a.pid"

ffmpeg -nostdin -hide_banner -loglevel error -re \
  -f lavfi -i "smptebars=size=1920x1080:rate=60:duration=2400" \
  -re -f lavfi -i "sine=frequency=880:sample_rate=48000:duration=2400" \
  -vf "drawbox=x=0:y=0:w=iw:h=ih:color=white:t=fill:enable='eq(mod(n\,600)\,0)'" \
  -af "volume=volume='if(lt(mod(t\,10)\,0.05)\,1\,0.25)':eval=frame" \
  -c:v mpeg2video -b:v 20M -minrate 20M -maxrate 20M -bufsize 4M -g 60 -threads 2 \
  -c:a mp2 -b:a 192k -ar 48000 -ac 2 \
  -f mpegts "udp://127.0.0.1:17592?pkt_size=1316" \
  > "$RUN/source-b.log" 2>&1 &
echo $! > "$RUN/source-b.pid"
```

The two senders share this host's CPU. Record that in the workload field;
keep the sender command lines identical between Phase A and Phase B. If a
second machine is available for the same fixture, record its host and keep
the network path identical.

### 4.2 Start the native daemon

Use a fresh show bundle per phase. `--record-program` configures slot 1 but
does not open it until `remote-record-start`. `--record-wav` adds a
crash-safe linear-PCM WAV sidecar beside the MP4 for audio-continuity
analysis. The status listener requires a 32..=256-byte
`FREEMIXD_STATUS_TOKEN`.

```sh
FREEMIXD_PACING_TRACE=1 \
FREEMIXD_STATUS_TOKEN="$STATUS_TOKEN" \
RUST_BACKTRACE=1 \
"$DAEMON" serve "$SHOW" \
  --listen 127.0.0.1:17630 \
  --status-listen 127.0.0.1:17631 \
  --native-media \
  --record-program "$RUN/recording/program.mp4" \
  --record-wav \
  --record-bitrate-kbps 12000 \
  --record-audio-bitrate-kbps 192 \
  > "$RUN/daemon.stdout" 2> "$RUN/daemon.stderr" &
echo $! > "$RUN/daemon.pid"
```

Wait for readiness and parse the stdout records (do not rely on the TCP
heartbeat as readiness):

```sh
for i in $(seq 1 120); do
  grep -q '^FREEMIXD_READY' "$RUN/daemon.stdout" && \
    grep -q '^FREEMIXD_STATUS_READY' "$RUN/daemon.stdout" && break
  sleep 0.5
done
cat "$RUN/daemon.stdout" | tee "$RUN/ready-records.txt"
ADDR=$(awk -F'\t' '$1=="FREEMIXD_READY"{split($3,a,"="); print a[2]}' "$RUN/daemon.stdout" | head -1)
PROJECT_ID=$(awk -F'\t' '$1=="FREEMIXD_READY"{split($4,a,"="); print a[2]}' "$RUN/daemon.stdout" | head -1)
STATUS_ADDR=$(awk -F'\t' '$1=="FREEMIXD_STATUS_READY"{split($3,a,"="); print a[2]}' "$RUN/daemon.stdout" | head -1)
echo "ADDR=$ADDR PROJECT_ID=$PROJECT_ID STATUS_ADDR=$STATUS_ADDR" | tee "$RUN/ids.txt"

curl -fsS "http://$STATUS_ADDR/healthz" | tee "$RUN/healthz-ready.txt"
curl -fsS "http://$STATUS_ADDR/readyz" | tee "$RUN/readyz-ready.txt"
curl -fsS -H "Authorization: Bearer $STATUS_TOKEN" \
  "http://$STATUS_ADDR/v1/support-bundle" > "$RUN/bundle-ready.txt"
```

If `/readyz` fails, check `daemon.stderr` and stop; the show did not become
ready. `remote-status` and `remote-diagnostics` also prove the control port
is serving.

### 4.3 Wait for both sources, start recording and stream

```sh
for i in $(seq 1 120); do
  "$CLI" remote-input-stream-status "$ADDR" > "$RUN/network-inputs-ready.txt" 2>&1 || true
  if grep -q 'input=10.*state=live' "$RUN/network-inputs-ready.txt" && \
     grep -q 'input=11.*state=live' "$RUN/network-inputs-ready.txt"; then
    break
  fi
  sleep 0.5
done
cat "$RUN/network-inputs-ready.txt"

"$CLI" remote-status "$ADDR" | tee "$RUN/status-ready.txt"
"$CLI" remote-diagnostics "$ADDR" | tee "$RUN/diagnostics-ready.txt"

"$CLI" remote-record-start "$ADDR" | tee "$RUN/record-start.txt"
sleep 1
"$CLI" remote-stream-start "$ADDR" 1 | tee "$RUN/stream-start.txt"

for i in $(seq 1 90); do
  "$CLI" remote-streams "$ADDR" > "$RUN/streams-live.txt" 2>&1 || true
  grep -q 'state=live' "$RUN/streams-live.txt" && break
  sleep 1
done
cat "$RUN/streams-live.txt"

for i in $(seq 1 30); do
  [ -s "$RUN/recording/program.mp4" ] && [ -s "$RUN/recording/program.wav" ] && break
  sleep 0.5
done
ls -l "$RUN/recording" | tee "$RUN/recording-files-before.txt"
curl -fsS -H "Authorization: Bearer $STATUS_TOKEN" \
  "http://$STATUS_ADDR/v1/support-bundle" > "$RUN/bundle-before-run.txt"
grep -E 'recorders=|stream target=|disk_alert=' "$RUN/bundle-before-run.txt"
```

Check the bundle's operator-state lines show recorder slot 1 configured and
running (`recorders=desired=true,false configured=true,false
running=true,false`) and stream target 1 desired/realized. Check the network
inputs show `state=live` for inputs 10 and 11 and `bitrate_bps` nonzero. If
the sources have startup frame drops, note them; this is why the pacing
analysis splits the first 2 s from steady state.

### 4.4 Phase B only: attach egui Studio

Use a real logged-in macOS GUI session (WindowServer); connecting via a bare
SSH session without an active display cannot exercise egui. Do not pass
`--project`/`--daemon` (that would start a second daemon); `--connect` owns
an existing daemon only. Use a fresh `FREEMIX_STUDIO_PREFS` path so saved
layouts do not mask a default attach. Do not enable `capture-meter-signal`.

```sh
# Optional one-shot connection diagnostic (opens a short-lived viewer session):
"$STUDIO" --connect "$ADDR" --project-id "$PROJECT_ID" --role viewer --diagnose \
  | tee "$RUN/studio-diagnose.txt"

FREEMIX_STUDIO_PREFS="$RUN/studio.conf" \
"$STUDIO" --connect "$ADDR" --project-id "$PROJECT_ID" --role operator \
  > "$RUN/studio.stdout" 2> "$RUN/studio.stderr" &
echo $! > "$RUN/studio.pid"
```

After a few seconds, verify the attach through the status bundle: the
statistics section should report a higher `control.subscribers` than the
daemon-alone baseline and monitor-tap metrics should start moving:

```sh
sleep 5
curl -fsS -H "Authorization: Bearer $STATUS_TOKEN" \
  "http://$STATUS_ADDR/v1/support-bundle" > "$RUN/bundle-with-studio.txt"
grep -E 'metric (control\.subscribers|monitor\.frames_|preview_monitor)' \
  "$RUN/bundle-with-studio.txt" | tee "$RUN/studio-attach-metrics.txt"
```

## 5. Sample memory and live metrics

Start background samplers before the 30-minute workload and stop them after
it. Use `ps` RSS sampling for memory (there is no daemon RSS gauge) and take
one diagnostics/network/stream/status snapshot per minute. Each snapshot is
a separate short CLI session; keep the cadence modest to avoid perturbing
the measurement.

```sh
(
  DPID=$(cat "$RUN/daemon.pid")
  while kill -0 "$DPID" 2>/dev/null; do
    ts=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    echo "$ts daemon $(ps -o rss=,vsz=,pcpu=,etime= -p "$DPID" | tr -s ' ')" \
      >> "$RUN/memory-daemon.log"
    if [ -f "$RUN/studio.pid" ]; then
      SPID=$(cat "$RUN/studio.pid")
      if kill -0 "$SPID" 2>/dev/null; then
        echo "$ts studio $(ps -o rss=,vsz=,pcpu=,etime= -p "$SPID" | tr -s ' ')" \
          >> "$RUN/memory-studio.log"
      fi
    fi
    sleep 5
  done
) &
echo $! > "$RUN/memory-sampler.pid"

(
  deadline=$(( $(date +%s) + 1800 ))
  while [ "$(date +%s)" -lt "$deadline" ]; do
    ts=$(date -u +%Y%m%dT%H%M%SZ)
    echo "=== $ts ===" >> "$RUN/diagnostics.log"
    "$CLI" remote-diagnostics "$ADDR" >> "$RUN/diagnostics.log" 2>&1 || true
    echo "=== $ts ===" >> "$RUN/network-inputs.log"
    "$CLI" remote-input-stream-status "$ADDR" >> "$RUN/network-inputs.log" 2>&1 || true
    echo "=== $ts ===" >> "$RUN/stream-targets.log"
    "$CLI" remote-streams "$ADDR" >> "$RUN/stream-targets.log" 2>&1 || true
    echo "=== $ts ===" >> "$RUN/status.log"
    "$CLI" remote-status "$ADDR" >> "$RUN/status.log" 2>&1 || true
    curl -fsS -H "Authorization: Bearer $STATUS_TOKEN" \
      "http://$STATUS_ADDR/v1/support-bundle" \
      > "$RUN/bundle-sample-$ts.txt" 2>/dev/null || true
    sleep 60
  done
) &
echo $! > "$RUN/diagnostics-sampler.pid"
```

## 6. Run the 30-minute workload

Create the workload script in `$RUN` and run it. It starts the 30-minute
clock immediately; each CLI transition is timed end-to-end, including
process start, TCP handshake, durable event and `RuntimeEvent` realization
wait. A non-zero CLI exit aborts the run and is recorded in the TSV.

```sh
cat > "$RUN/workload.py" <<'PY'
import subprocess, sys, time

cli, addr, log = sys.argv[1:4]
PERIOD = 15.0          # seconds between transitions
TRANSITIONS = 120      # 120 * 15 s = 1800 s
FADE_FRAMES = "30"

def call(label, args):
    t0 = time.perf_counter()
    wall0 = time.time()
    cp = subprocess.run([cli, *args], stdout=subprocess.PIPE,
                        stderr=subprocess.STDOUT, text=True)
    wall1 = time.time()
    dt_ms = (time.perf_counter() - t0) * 1000.0
    with open(log, "a") as f:
        f.write(f"{label}\t{wall0:.3f}\t{wall1:.3f}\t{dt_ms:.2f}\t{cp.returncode}\n")
    if cp.returncode != 0:
        raise SystemExit(f"{label} failed: {cp.stdout}")

start = time.monotonic()
for i in range(TRANSITIONS):
    due = start + i * PERIOD
    delay = due - time.monotonic()
    if delay > 0:
        time.sleep(delay)
    target = 10 if i % 2 == 0 else 11
    call(f"preview-{i:03d}-to-{target}", ["remote-preview", addr, str(target)])
    if i % 2 == 0:
        call(f"cut-{i:03d}", ["remote-cut", addr])
    else:
        call(f"fade-{i:03d}", ["remote-fade", addr, FADE_FRAMES])
PY

: > "$RUN/command-latency.tsv"
date -u +%Y-%m-%dT%H:%M:%SZ | tee "$RUN/workload-start.txt"
python3 "$RUN/workload.py" "$CLI" "$ADDR" "$RUN/command-latency.tsv" \
  2>&1 | tee "$RUN/workload.log"
date -u +%Y-%m-%dT%H:%M:%SZ | tee "$RUN/workload-end.txt"
```

This schedules 60 cuts and 60 30-frame fades over 30 minutes (120
transitions at 15 s intervals), with a Preview command before every take.
The initial Program/Preview state is `11`/`10`; see the sanity check in
section 3.

## 7. Stop cleanly and collect evidence

Stop the samplers, stream, recorder, Studio (Phase B only), then the daemon
with `SIGTERM` so final `FREEMIXD_RECORDER`, `FREEMIXD_STREAM`,
`FREEMIXD_TELEMETRY` and `FREEMIXD_PACING_TRACE` records are written to
stderr. Then stop the source senders and `caffeinate`.

```sh
kill "$(cat "$RUN/memory-sampler.pid")" "$(cat "$RUN/diagnostics-sampler.pid")" \
  2>/dev/null || true

"$CLI" remote-stream-stop "$ADDR" 1 | tee "$RUN/stream-stop.txt"
"$CLI" remote-record-stop "$ADDR" | tee "$RUN/record-stop.txt"
sleep 2

if [ -f "$RUN/studio.pid" ]; then
  kill -TERM "$(cat "$RUN/studio.pid")" 2>/dev/null || true
  sleep 1
fi

DPID=$(cat "$RUN/daemon.pid")
kill -TERM "$DPID"
for i in $(seq 1 240); do
  kill -0 "$DPID" 2>/dev/null || break
  sleep 0.5
done
if kill -0 "$DPID" 2>/dev/null; then
  echo "ERROR: daemon still running after 120 s" | tee "$RUN/shutdown-error.txt"
fi

for pidfile in source-a.pid source-b.pid caffeinate.pid; do
  [ -f "$RUN/$pidfile" ] && kill "$(cat "$RUN/$pidfile")" 2>/dev/null || true
done
```

Verify shutdown evidence is present and extract the structured records:

```sh
test -s "$RUN/daemon.stderr"
awk -F'\t' '
  $1=="FREEMIXD_TELEMETRY" {t++}
  $1=="FREEMIXD_PACING_TRACE" {p++}
  $1=="FREEMIXD_RECORDER" {r++}
  $1=="FREEMIXD_STREAM" {s++}
  END {printf "telemetry=%d pacing=%d recorder=%d stream=%d\n", t+0, p+0, r+0, s+0}
' "$RUN/daemon.stderr" | tee "$RUN/record-counts.txt"

awk -F'\t' '$1=="FREEMIXD_TELEMETRY"' "$RUN/daemon.stderr" > "$RUN/telemetry.tsv"
awk -F'\t' '$1=="FREEMIXD_PACING_TRACE"' "$RUN/daemon.stderr" > "$RUN/pacing-trace.tsv"
awk -F'\t' '$1=="FREEMIXD_RECORDER"' "$RUN/daemon.stderr" > "$RUN/recorder-records.tsv"
awk -F'\t' '$1=="FREEMIXD_STREAM"' "$RUN/daemon.stderr" > "$RUN/stream-records.tsv"
awk -F'\t' '$1=="FREEMIXD_SOURCE_SYNC"' "$RUN/daemon.stderr" > "$RUN/source-sync.tsv"
awk -F'\t' '$1=="FREEMIXD_ALERT"' "$RUN/daemon.stderr" > "$RUN/alerts.tsv"

# Last support bundle captured by the minute sampler:
cp "$(ls -t "$RUN"/bundle-sample-*.txt | head -1)" "$RUN/bundle-final.txt"
```

### 7.1 Extract p50/p95/p99/max and the other structured records

Write and run this extractor over `$RUN`. It prints pacing-trace
distributions (all frames, steady state after the first 2 s = 120 frames at
60 fps, and command-marked frames after 2 s), selected telemetry fields,
final recorder/stream records, source-sync records and support-bundle
metrics.

```sh
cat > "$RUN/analyze_baseline.py" <<'PY'
import math
import pathlib
import sys

run = pathlib.Path(sys.argv[1])
stderr = (run / "daemon.stderr").read_text(errors="replace")
lines = stderr.splitlines()

def rec(prefix):
    return [line for line in lines if line.startswith(prefix)]

def fields(line):
    out = {}
    for part in line.split("\t")[1:]:
        if "=" in part:
            key, value = part.split("=", 1)
            out[key] = value
    return out

def pct(values, p):
    if not values:
        return float("nan")
    values = sorted(values)
    rank = max(1, min(len(values), math.ceil(p * len(values) / 100)))
    return values[rank - 1]

def dist(values):
    if not values:
        return "n=0"
    return (f"n={len(values)} p50={pct(values, 50):.2f} "
            f"p95={pct(values, 95):.2f} p99={pct(values, 99):.2f} "
            f"max={max(values):.2f}")

telemetry = rec("FREEMIXD_TELEMETRY\t")
print(f"telemetry_records={len(telemetry)}")
if telemetry:
    tf = fields(telemetry[-1])
    keys = [
        "gpu_backend", "gpu_adapter", "gpu_timing",
        "gpu_pass_samples_total", "gpu_pass_p50_ms", "gpu_pass_p95_ms",
        "gpu_pass_p99_ms", "gpu_samples_pending", "gpu_samples_dropped",
        "gpu_samples_unavailable",
        "host_lateness_samples_total", "host_lateness_p50_ms",
        "host_lateness_p95_ms", "host_lateness_p99_ms",
        "audio_sink_depth", "audio_sink_peak_depth", "audio_sink_dropped",
        "audio_source_stalls", "audio_leading_silence_samples",
        "audio_eos_padding_blocks", "audio_retained_bytes",
        "audio_observed_peak_retained_bytes",
        "camera_frames_received", "camera_frames_ingested",
        "camera_native_dropped", "camera_queue_depth",
        "camera_queue_peak_depth", "camera_queue_dropped",
        "presentation_active", "presentation_pending_depth",
        "presentation_peak_pending_depth", "presentation_dropped",
        "recorder_configured", "recorder_outstanding_pairs",
        "recorder_observed_peak_outstanding_pairs", "recorder_retained_bytes",
        "recorder_observed_peak_retained_bytes",
        "stream_pairs_enqueued_total", "stream_pairs_dropped_total",
        "monitor_frames_published", "monitor_frames_failed",
        "monitor_frames_skipped", "preview_monitor_frames_published",
        "preview_monitor_frames_failed", "preview_monitor_frames_skipped",
        "metric_errors", "metric_samples_dropped", "disk_alert",
        "disk_free_bytes",
    ]
    for key in keys:
        print(f"telemetry.{key}={tf.get(key, 'MISSING')}")

trace = rec("FREEMIXD_PACING_TRACE\t")
print(f"pacing_trace_records={len(trace)}")
if trace:
    pf = fields(trace[-1])
    rows = []
    for token in pf.get("samples", "").split(","):
        if not token:
            continue
        parts = token.split(":")
        lateness_ms = float(parts[0]) / 1000.0
        realize_ms = float(parts[1]) / 1000.0
        command = len(parts) >= 5 and parts[4] == "c"
        rows.append((lateness_ms, realize_ms, command))
    trace_frames = int(pf.get("frames", "0"))
    traced = int(pf.get("traced", str(len(rows))))
    lateness = [row[0] for row in rows]
    realize = [row[1] for row in rows]
    split = min(len(rows), 120)  # first 2 s at 60 fps
    steady = rows[split:]
    frame_ms = 1000.0 / 60.0
    print(f"pacing.frames={trace_frames} traced={traced}")
    print(f"lateness_all_ms[{dist(lateness)}]")
    print(f"lateness_after_2s_ms[{dist([r[0] for r in steady])}]")
    print(f"realize_all_ms[{dist(realize)}]")
    print(f"realize_after_2s_ms[{dist([r[1] for r in steady])}]")
    late1 = sum(1 for r in steady if r[0] > frame_ms)
    latehalf = sum(1 for r in steady if r[0] >= frame_ms / 2.0)
    print(f"late_after_2s gt_1_frame_16.67ms={late1} ge_half_frame_8.33ms={latehalf}")
    command_rows = [r for r in steady if r[2]]
    idle_rows = [r for r in steady if not r[2]]
    print(f"command_frames_after_2s n={len(command_rows)} "
          f"lateness[{dist([r[0] for r in command_rows])}] "
          f"realize[{dist([r[1] for r in command_rows])}]")
    print(f"idle_frames_after_2s n={len(idle_rows)} "
          f"lateness[{dist([r[0] for r in idle_rows])}] "
          f"realize[{dist([r[1] for r in idle_rows])}]")

recorder = rec("FREEMIXD_RECORDER\t")
print(f"recorder_reports={len(recorder)}")
for line in recorder:
    print("RECORDER " + line)

streams = rec("FREEMIXD_STREAM\t")
print(f"stream_reports={len(streams)}")
for line in streams:
    print("STREAM " + line)

sync = rec("FREEMIXD_SOURCE_SYNC\t")
print(f"source_sync_records={len(sync)}")
last = {}
for line in sync:
    f = fields(line)
    if "input" in f:
        last[f["input"]] = line
for key in sorted(last):
    print("SOURCE_SYNC " + last[key])

alerts = rec("FREEMIXD_ALERT\t")
print(f"alert_records={len(alerts)}")
for line in alerts:
    print("ALERT " + line)
PY
python3 "$RUN/analyze_baseline.py" "$RUN" | tee "$RUN/summary.txt"

grep -E '^metric (frame\.|gpu\.|audio\.|recorder\.|encoder\.|stream\.|camera\.|network\.|sync\.|disk\.|control\.|output\.)' \
  "$RUN/bundle-final.txt" | tee "$RUN/bundle-metrics-selected.txt"
```

Useful direct `FREEMIXD_TELEMETRY` fields are documented in
`apps/freemixd/src/native_telemetry.rs`; `FREEMIXD_PACING_TRACE`'s format and
`:c` command marker are in `apps/freemixd/src/pacing_trace.rs`. The support
bundle is `fm-statistics-v1` text (`crates/services/fm-observability/src/snapshot.rs`);
its histogram lines carry `min=`, `max=`, `p50=`, `p95=`, `p99=` for
`frame.host_lateness_ms` and `gpu.pass_ms`.

### 7.2 Command-to-realization summary

From `$RUN/command-latency.tsv` (columns: label, wall start epoch s, wall
end epoch s, elapsed ms, exit code), compute p50/p95/p99/max separately for
cuts and fades and for the total of all CLI calls:

```sh
python3 - "$RUN/command-latency.tsv" <<'PY'
import math, sys
rows = []
for line in open(sys.argv[1]):
    parts = line.rstrip("\n").split("\t")
    if len(parts) == 5:
        rows.append((parts[0], float(parts[3]), int(parts[4])))
def pct(xs, p):
    xs = sorted(xs)
    return xs[max(1, min(len(xs), math.ceil(p * len(xs) / 100))) - 1]
for label, pred in [
    ("all", lambda name: True),
    ("preview", lambda name: name.startswith("preview-")),
    ("cut", lambda name: name.startswith("cut-")),
    ("fade", lambda name: name.startswith("fade-")),
]:
    xs = [dt for name, dt, rc in rows if pred(name)]
    failures = sum(1 for name, dt, rc in rows if pred(name) and rc != 0)
    if xs:
        print(f"{label}: n={len(xs)} failures={failures} "
              f"p50={pct(xs,50):.2f}ms p95={pct(xs,95):.2f}ms "
              f"p99={pct(xs,99):.2f}ms max={max(xs):.2f}ms")
PY
```

Also count `:c` frames in the pacing trace separately (the extractor above
prints them after 2 s). The `native_pacing` ignored measurement saved in
section 2 gives the server-side session cut round trip; label it as a
protocol-session diagnostic, not the baseline's CLI end-to-end latency.

### 7.3 Recording, WAV and HLS verification

Verify the recording decodes cleanly and count its frames; the native
recorder tests use the same ffprobe/ffmpeg checks
(`apps/freemixd/tests/native_record_resilience.rs`). Compare decoded video
frames to the recorder's `completed_pairs`/`accepted_pairs` report.

```sh
MP4="$RUN/recording/program.mp4"
WAV="$RUN/recording/program.wav"

ffprobe -v error -count_frames -count_packets -select_streams v:0 \
  -show_entries stream=codec_name,width,height,r_frame_rate,avg_frame_rate,time_base,start_time,duration,nb_read_frames,nb_read_packets \
  -of default=noprint_wrappers=1 "$MP4" | tee "$RUN/ffprobe-video.txt"

ffprobe -v error -count_frames -count_packets -select_streams a:0 \
  -show_entries stream=codec_name,sample_rate,channels,start_time,duration,nb_read_frames,nb_read_packets \
  -of default=noprint_wrappers=1 "$MP4" | tee "$RUN/ffprobe-audio.txt"

# Empty stderr and exit 0 = complete audio+video decode with no decoder complaint.
ffmpeg -v error -i "$MP4" -map 0:v:0 -map 0:a:0 -f null - \
  > "$RUN/decode-mp4.stdout" 2> "$RUN/decode-mp4.stderr"
echo "decode-mp4-status=$?" | tee "$RUN/decode-mp4-status.txt"
cat "$RUN/decode-mp4.stderr"

# WAV sidecar header/decode and gap detection. Sources are continuous tones,
# so any sustained silence inside the segment is an audio gap.
ffprobe -v error -show_entries stream=sample_rate,channels,duration \
  -of default=noprint_wrappers=1 "$WAV" | tee "$RUN/ffprobe-wav.txt"
ffmpeg -v error -i "$WAV" -f null - \
  > "$RUN/decode-wav.stdout" 2> "$RUN/decode-wav.stderr"
echo "decode-wav-status=$?" | tee "$RUN/decode-wav-status.txt"
ffmpeg -hide_banner -nostats -i "$WAV" -af silencedetect=noise=-45dB:duration=0.05 \
  -f null - 2>&1 | tee "$RUN/wav-silencedetect.txt"
grep -E 'silence_(start|end)' "$RUN/wav-silencedetect.txt" | tee "$RUN/wav-silence-intervals.txt"

# HLS local stream output: playlist and segments should exist and probe.
ls -lh "$RUN/hls" | tee "$RUN/hls-files.txt"
ffprobe -v error -show_entries format=duration,size \
  -show_entries stream=codec_name,width,height,r_frame_rate,sample_rate,channels \
  -of default=noprint_wrappers=1 "$RUN/hls/index.m3u8" | tee "$RUN/ffprobe-hls.txt"
```

Decoded A/V packet timeline (container start/end offset and max inter-packet
gaps):

```sh
ffprobe -v error -select_streams v:0 \
  -show_entries packet=pts_time,dts_time,duration_time -of json "$MP4" \
  > "$RUN/video-packets.json"
ffprobe -v error -select_streams a:0 \
  -show_entries packet=pts_time,dts_time,duration_time -of json "$MP4" \
  > "$RUN/audio-packets.json"
python3 - "$RUN" <<'PY'
import json, pathlib, sys
run = pathlib.Path(sys.argv[1])
def packets(name):
    data = json.loads((run / name).read_text())["packets"]
    rows = []
    for pkt in data:
        if "pts_time" not in pkt:
            continue
        pts = float(pkt["pts_time"])
        dur = float(pkt.get("duration_time") or 0.0)
        rows.append((pts, dur))
    rows.sort()
    return rows
def stats(name):
    rows = packets(name)
    if not rows:
        return (name, 0, 0.0, 0.0, 0.0)
    first = rows[0][0]
    end = max(pts + dur for pts, dur in rows)
    max_gap = 0.0
    for (pts0, dur0), (pts1, dur1) in zip(rows, rows[1:]):
        max_gap = max(max_gap, (pts1 - (pts0 + dur0)) * 1000.0)
    return (name, len(rows), first, end, max_gap)
v = stats("video-packets.json")
a = stats("audio-packets.json")
print(f"video packets={v[1]} first_pts={v[2]:.6f}s end_pts={v[3]:.6f}s max_gap={v[4]:.2f}ms")
print(f"audio packets={a[1]} first_pts={a[2]:.6f}s end_pts={a[3]:.6f}s max_gap={a[4]:.2f}ms")
print(f"start_av_offset_ms={(a[2]-v[2])*1000:.2f}")
print(f"end_av_offset_ms={(a[3]-v[3])*1000:.2f}")
print(f"drift_ms={(a[3]-v[3]-(a[2]-v[2]))*1000:.2f}")
PY
```

Optionally verify the 10-second flash/amplitude markers on the first two
minutes of the recording to check source-to-output A/V marker alignment.
The decoded video flash occurs on one frame; the decoded WAV amplitude step
begins at the matching source time. This is a recorded-output check, not a
glass-to-glass measurement. The source sync samples in
`$RUN/source-sync.tsv` and `$RUN/diagnostics.log` provide the live drift,
correction, buffer, resync/underrun/overrun and picture drop/repeat counts
for both inputs over the full 30 minutes.

## 8. Results-table template

### 8.1 Gate evidence record

Record one row per gate with commit, OS, device/driver, workload, commands,
skips and results. Attach the raw command output and evidence files.

| Gate | Command(s) | Commit | Host OS / arch | Device / driver | Workload | Skips | Result | Evidence file |
|---|---|---|---|---|---|---|---|---|
| Policy checks | `cargo run --quiet -p xtask -- parity check`; `deps check`; `matrix check` | | `Darwin 27.3.0 arm64` | Apple M5 / Metal 4 | repo checks | none expected | | |
| Designated parity run | `cargo run --quiet -p xtask -- parity run IN-015 IN-026 SW-001 SW-002 OR-003 OR-006 AU-004 RC-015` | | `Darwin 27.3.0 arm64` | Apple M5 / Metal 4 | acceptance suite | explicit `SKIP` lines + skip notices | | `parity-run-*-designated.txt` |
| Native pacing startup gate | `FM_REQUIRE_NATIVE_MEDIA=1 FM_REQUIRE_FFMPEG=1 FREEMIXD_PACING_BINARY=… cargo test -p freemixd --features native-media --test native_pacing recorder_and_stream_startup_never_make_program_frames_late -- --exact --nocapture` | | `Darwin 27.3.0 arm64` | Apple M5 / Metal 4; FFmpeg 9.1 | 64×48@25, recorder+2 HLS, startup frames | | | `native-pacing-startup-gate.txt` |
| Native pacing diagnostic | `… measure_program_pacing_while_recording_streaming_and_cutting -- --ignored --exact --nocapture` | | `Darwin 27.3.0 arm64` | Apple M5 / Metal 4; FFmpeg 9.1 | 25 s, 64×48@25, 7.5 cuts/s, 2 HLS | | | `native-pacing-measurement.txt` |
| Native soak diagnostic | `FM_REQUIRE_NATIVE_MEDIA=1 FM_REQUIRE_FFMPEG=1 cargo test -p freemixd --test native_soak --all-features -- --ignored --nocapture` | | `Darwin 27.3.0 arm64` | Apple M5 / Metal 4; FFmpeg 9.1 | 60 s, 64×48@25 generators, diagnostic-not-certification | | | `native-soak-diagnostic.txt` |
| Phase A — daemon alone | `workload.py` (120 transitions/1800 s), recording + HLS | | `Darwin 27.3.0 arm64` | Apple M5 / Metal 4; FFmpeg 9.1 | 2×1080p60@60/1 UDP MPEG-TS + audio; Preview/Program; 60 cuts/60 fades; record + 1 HLS | | | `summary.txt`, recording, HLS |
| Phase B — egui attached | same as A, plus `freemix-studio --connect …` | | `Darwin 27.3.0 arm64` | Apple M5 / Metal 4; FFmpeg 9.1; egui/eframe | A + Studio attached (monitor taps/thumbnails) | | | `summary.txt`, `studio-*`, recording, HLS |
| Output verification | ffprobe/ffmpeg decode, WAV silencedetect, packet timeline, HLS probe | | `Darwin 27.3.0 arm64` | Apple M5 / Metal 4; FFmpeg 9.1 | Phase A/B recordings | | | `ffprobe-*.txt`, `decode-*`, `wav-*`, `video-packets.json`, `audio-packets.json` |

### 8.2 Phase metrics (fill from `summary.txt`, bundles, logs)

| Metric | Source (exact) | Phase A daemon alone | Phase B egui attached | Notes / target |
|---|---|---|---|---|
| Run start → end (UTC) / measured duration | `workload-start.txt`, `workload-end.txt`, `recording` length | | | 1800 s workload; record actual recording duration |
| Commit (and dirty diff hash) | `host.txt` | | | same commit for both phases |
| OS / device / driver | `host.txt`, telemetry `gpu_backend`/`gpu_adapter`/`gpu_timing` | | | |
| Frame lateness p50 / p95 / p99 / max (all frames) | `FREEMIXD_PACING_TRACE` raw samples | | | ms; host wake lateness past pacer deadline |
| Frame lateness p50 / p95 / p99 / max (after 2 s warm-up) | same, rows after 120 frames | | | ms; primary frame metric |
| Realization duration p50 / p95 / p99 / max (after 2 s) | same `realize_us` | | | ms; includes synchronous Program readback/compose/pack |
| Frame lateness p50 / p95 / p99 / max from telemetry | `FREEMIXD_TELEMETRY` `host_lateness_*` | | | aggregate retained sample; cross-check |
| Late frames > 1 frame (>16.67 ms, after 2 s) | pacing trace extractor | | | count; target zero after warm-up (roadmap Step 5) |
| Late frames ≥ half frame (≥8.33 ms, after 2 s) | pacing trace; statistics `frame.late_total` / `frame.late_ratio` | | | count/ratio; statistics defines lateness to half-frame |
| Dropped frames — camera received / ingested / native dropped / queue dropped | telemetry `camera_*` | | | count; after warm-up target zero app-caused |
| Dropped frames — stream pairs enqueued / dropped | telemetry `stream_pairs_*`; bundle `stream.*` | | | |
| Dropped frames — presentation | telemetry `presentation_*` | | | expected inactive/false when headless |
| Network inputs dropped / late frames, reconnects, bitrate, buffer | `remote-input-stream-status` snapshots (`network-inputs.log`) | | | per input 10 and 11 |
| Audio gaps — sink dropped / source stalls / sink depth peak | telemetry `audio_sink_dropped`, `audio_source_stalls`, `audio_sink_peak_depth` | | | count/depth; target zero gaps |
| Audio gaps — source sync underruns / overruns / resyncs / picture drops/repeats | `FREEMIXD_SOURCE_SYNC` last per input, `diagnostics.log` SourceSync | | | per input 10 and 11 |
| Audio gaps — decoded WAV silence intervals | `wav-silence-intervals.txt` | | | intervals (seconds); expected none inside segment |
| A/V offset — source sync drift/correction/buffer | `diagnostics.log` / `source-sync.tsv` | | | per input; ppm, ms; correction counts |
| A/V offset — decoded container start / end / drift | `video-packets.json` / `audio-packets.json` script | | | ms; includes muxer/encoder priming; not glass-to-glass |
| A/V offset — optional marker check | flash/amplitude markers on decoded output | | | ms; output timeline check |
| Command-to-realization — CLI end-to-end cut p50/p95/p99/max | `command-latency.tsv` script | | | ms; includes process start/handshake/event wait |
| Command-to-realization — CLI end-to-end fade p50/p95/p99/max | `command-latency.tsv` script | | | ms; fade duration 30 frames |
| Command-to-realization — CLI end-to-end preview p50/p95/p99/max | `command-latency.tsv` script | | | ms |
| Command-to-realization — command frames after 2 s (count, lateness, realize) | pacing trace `:c` rows | | | frame-level marker; not receipt-to-event time |
| Command-to-realization — server cut round trip (diagnostic) | `native-pacing-measurement.txt` | | | protocol test session; diagnostic-only |
| GPU readback time | **not instrumented** | | | record `unavailable`; no direct metric in this build |
| GPU pass time p50/p95/p99/max | bundle `gpu.pass_ms`; telemetry `gpu_pass_*` | | | GPU timestamped fullscreen render passes only; excludes readback/queue/present; require `gpu_timing=Supported` |
| GPU timing samples pending / dropped / unavailable | telemetry `gpu_samples_*`, `metric_errors`, `metric_samples_dropped` | | | |
| Monitor taps published / failed / skipped | telemetry `monitor_frames_*`, `preview_monitor_frames_*`; bundle `monitor.*` | | | expect ~0 in Phase A, active in Phase B; 10 fps target per tap |
| Memory — daemon RSS min / max / end / delta | `memory-daemon.log` (`ps` RSS KiB) | | | max/end; bounded memory |
| Memory — Studio RSS min / max / end | `memory-studio.log` | | | Phase B only |
| Queue depth — audio sink current / peak, retained bytes peak | telemetry `audio_sink_depth/peak`, `audio_retained_*` | | | blocks / bytes |
| Queue depth — recorder outstanding pairs current / peak, retained bytes peak | telemetry `recorder_*`; bundle `recorder.outstanding_pairs` | | | pairs / bytes |
| Queue depth — encoder outstanding / capacity / utilization | bundle `encoder.*` metrics | | | pairs / ratio; max over samples |
| Queue depth — camera queue depth / peak / dropped | telemetry `camera_queue_*` | | | |
| Recorder report | `FREEMIXD_RECORDER` (`slot=1`) | | | `outcome`, `accepted_pairs`, `completed_pairs`, `output_bytes`, `wav_bytes`, `duration_ms`, `output_finalization`, `cleanup`, `backlog_peak_bytes`, `failure`; expect Clean/Synced/Complete/no failure and equal pairs |
| Stream final report | `FREEMIXD_STREAM` (`target=1`) | | | `state`, `muxed_bytes`, `out_time_us`, `connected`, `enqueued_pairs`, `dropped_pairs`, `failure` |
| Alerts / health | `FREEMIXD_ALERT`, `diagnostics.log` `Health(...)` | | | firing alerts; `cpu` unavailable on macOS; GPU proxy if timestamps supported |
| Recording video | `ffprobe-video.txt` | | | codec h264, 1920×1080, 60/1, frame count vs `completed_pairs` |
| Recording audio | `ffprobe-audio.txt` | | | codec aac, 48000 Hz, stereo; duration relationship to video |
| Clean decode | `decode-mp4-status.txt`, `decode-wav-status.txt` | | | exit 0, empty stderr |
| HLS output | `hls-files.txt`, `ffprobe-hls.txt` | | | playlist + segments exist; probes video/audio; final `FREEMIXD_STREAM` connected/no failure |

### 8.3 Artifact checklist per phase

- `host.txt`, `ids.txt`, `ready-records.txt`, `show-inputs.txt`,
  `show-outputs.txt`, `show-streams.txt`, `settings-import.txt`
- `daemon.stdout`, `daemon.stderr`, `telemetry.tsv`, `pacing-trace.tsv`,
  `recorder-records.tsv`, `stream-records.tsv`, `source-sync.tsv`,
  `alerts.tsv`, `summary.txt`
- `healthz-ready.txt`, `readyz-ready.txt`, `bundle-ready.txt`,
  `bundle-before-run.txt`, `bundle-with-studio.txt` (Phase B),
  `bundle-sample-*.txt`, `bundle-final.txt`, `bundle-metrics-selected.txt`
- `diagnostics-ready.txt`, `diagnostics.log`, `network-inputs.log`,
  `stream-targets.log`, `status.log`
- `command-latency.tsv`, `workload-start.txt`, `workload-end.txt`,
  `workload.log`, `memory-daemon.log`, `memory-studio.log`
- `recording/program.mp4`, `recording/program.wav`,
  `recording/program.fmsession` and any `FREEMIXD_RECORDER_SESSION` records;
  `ffprobe-video.txt`, `ffprobe-audio.txt`, `decode-mp4-status.txt`,
  `decode-wav-status.txt`, `wav-silencedetect.txt`,
  `wav-silence-intervals.txt`, `video-packets.json`, `audio-packets.json`
- `hls/index.m3u8`, `hls/segment-*.ts`, `hls-files.txt`, `ffprobe-hls.txt`
- `studio-diagnose.txt`, `studio.stdout`, `studio.stderr`,
  `studio-attach-metrics.txt` (Phase B)
- parity evidence record (with header/commit/host/device/driver/workload/
  commands/skips/results), `native-pacing-startup-gate.txt`,
  `native-pacing-measurement.txt`, `native-soak-diagnostic.txt`

## 9. What cannot be measured or automated in a headless sandbox

The named host above is a real macOS desktop with a Metal GPU and a GUI
session. A headless Linux Daytona sandbox (or an Xvfb-only host) can run the
build, simulated CLI tests, `xtask`, and loopback `ffmpeg` senders, but it
cannot produce valid baseline-show evidence for the following:

- **Real GPU / GPU driver / GPU timing.** A headless sandbox has no Apple M5
  or Metal driver; software adapters (`llvmpipe`/`lavapipe`) change GPU pass
  timings, contention, and pacing dramatically. GPU readback/pass numbers,
  adapter identity, and the "device/driver" gate fields are not
  representative. The current build also has no direct GPU readback timer
  anywhere; even on the named host only `gpu.pass_ms` (render passes) and
  pacing `realize`/tap counters are available unless new instrumentation is
  added.
- **egui native window and its presentation overhead.** `freemix-studio`
  needs a real display/WindowServer session for the egui-attached phase. Xvfb
  runs use software rendering and do not exercise real window presentation,
  monitor scanout, or operator input latency; a bare SSH session without a
  GUI cannot open Studio at all. The monitor-tap subscription/readback and
  thumbnail overhead can be approximated by a protocol subscriber in a
  sandbox, but that is not the egui baseline.
- **Fullscreen display outputs and presentation telemetry.** Headless native
  mode cannot open `--fullscreen-program`/`windowed display outputs`; the
  `presentation_*` telemetry stays inactive and physical display latency,
  vblank/scanout, and monitor hot-plug cannot be measured. (`--status-listen`
  and `--diagnostic-stop-after` are also unavailable with fullscreen
  presentation.)
- **Physical audio devices and audio callback behavior.** A sandbox has no
  macOS CoreAudio/headphone output, so audio-device underruns, monitor-bus
  latency, and output-device behavior are unmeasured. Audio continuity in
  the recording/stream can still be checked from decoded files, but that is
  the file timeline, not the sound card callback path.
- **Real cameras/capture devices, hardware SDI, and independent sources.**
  Loopback `ffmpeg` senders on the same host share CPU with the daemon; they
  are a deterministic workload, not physical capture hardware. Device
  enumeration, capture permissions, hot-plug, signal loss, and camera
  telemetry (`FREEMIXD_CAMERA_SOURCE`) need the named host/real devices. A
  headless Linux sandbox cannot validate the macOS AVFoundation capture
  path.
- **Physical/glass-to-glass A/V sync and audio latency.** No daemon metric
  or container PTS check observes the physical source→encode→decode→display/
  speaker path. The flash/amplitude marker check measures recorded-output
  timeline alignment only; calibrated lip-sync or glass-to-glass latency
  needs an external capture rig (camera/oscilloscope/display sensor), which
  a headless sandbox cannot automate.
- **External streaming and LAN/network conditions.** The baseline uses one
  local `hls://` destination so it is deterministic and has no third-party
  credentials. Remote RTMP/SRT ingest, WAN jitter/loss/reconnect, external
  services, and LAN client behavior are not exercised in a headless sandbox;
  if a real external destination is required, record its URL class, network
  path, and whether keys are redacted.
- **macOS power/thermal/battery and host scheduling state.** `powermetrics`,
  fan/thermal throttling, battery state, WindowServer compositing and the
  specific OS build are host-only. A sandbox's CPU scheduling/steal, clock and
  thermals are not interchangeable. (`remote-diagnostics` `cpu` utilization
  is unavailable on macOS; the statistics CPU utilization is Linux-only, so
  use the external `ps` sample on this host.)
- **30-minute soak validity from the existing short diagnostics.** The
  ignored `native_soak` run (64×48, 25 fps, generated inputs, silent audio,
  no stream/cameras/title/browser/two-box scene, restarts) and the 25-second
  `native_pacing` measurement are useful pre-flight diagnostics only; they
  do not substitute for the 30-minute 1080p60 recording+stream workload or
  for the four-hour Profile A certification in `testing-and-performance.md`.

## 10. Source-grounding index

- Roadmap Step 1.3 and gate evidence requirements:
  [`implementation-roadmap.md`](../spec/implementation-roadmap.md#whats-next)
- Performance profiles, latency caveat and pass thresholds:
  [`testing-and-performance.md`](../spec/testing-and-performance.md)
- Readiness stdout records, status listener, shutdown record order:
  `apps/freemixd/src/serve.rs`, `apps/freemixd/src/lib.rs`,
  `crates/services/fm-daemon-status/src/status_listener.rs`
- Pacing trace and per-frame lateness/realization marker:
  `apps/freemixd/src/pacing_trace.rs`
- Whole-run telemetry fields v4: `apps/freemixd/src/native_telemetry.rs`
- Statistics registry, metric names, sampling interval and alert rules:
  `crates/services/fm-daemon-statistics/src/statistics.rs`,
  `crates/services/fm-observability/src/snapshot.rs`
- Recorder/stream/source-sync record formats:
  `apps/freemixd/src/main.rs` (`FREEMIXD_RECORDER`),
  `apps/freemixd/src/native_stream_targets.rs` (`FREEMIXD_STREAM`),
  `crates/services/fm-daemon-native/src/native_sync.rs`
- Monitor tap demand, 10 fps target, nonblocking readback counters:
  `apps/freemixd/src/native_monitor_tap.rs`
- CLI remote commands waiting for durable + realized events and diagnostics
  output: `apps/freemix-cli/src/remote.rs`, `apps/freemix-cli/src/app.rs`
  (usage/help)
- Native pacing and soak diagnostics:
  `apps/freemixd/tests/native_pacing.rs`, `apps/freemixd/tests/native_soak.rs`
- Typed acceptance runner and evidence format:
  `tools/xtask/src/main.rs`, `tools/xtask/src/acceptance.rs`,
  `docs/progress/parity-evidence.md`
- Recording resilience/decode checks and HLS output shape:
  `apps/freemixd/tests/native_record_resilience.rs`,
  `crates/io/fm-codec-ffmpeg/src/stream.rs`
- Studio attach options and diagnostic mode:
  `apps/freemix-studio/src/args.rs`, `apps/freemix-studio/src/main.rs`
