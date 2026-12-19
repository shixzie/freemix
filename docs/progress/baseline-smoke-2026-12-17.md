# Baseline show smoke evidence (2026-12-17)

This records a **short, headless sandbox smoke**, not the roadmap's 30-minute
named-host baseline. It executed the runbook's authoring, two 1080p60 source
send/receive, native daemon startup, Preview/Program state, recording and one
HLS stream target to find command or environment blockers before a named-host
run.

## Host and build

- Host: Daytona sandbox `sbx_9a9f43Y6S8xytBS9ZoLUnk` (Debian 13 x86_64,
  4 vCPU, 16 GiB RAM, no physical GPU; lavapipe/llvmpipe Vulkan adapter).
- Base commit: `fdec54d9` plus the working tree changes of this session.
- Toolchain: Rust 1.97.0; release builds of `freemix-cli`, `freemix-studio`
  and `freemixd --features native-media` succeeded after gating the egui-only
  `style.debug` hover-audit field with `debug_assertions` for release builds.
- Driver: `gpu_backend=Vulkan gpu_adapter=llvmpipe (LLVM 19.1.7, 256 bits)`.
- Workload: two live `ffmpeg` senders, 1920x1080@60 MPEG-2 video at 20 Mb/s +
  48 kHz stereo MP2, UDP MPEG-TS to loopback ports `17591`/`17592`, 90-second
  sender duration; the daemon ran about 35 seconds with Program `11`,
  Preview `10`, recorder slot 1 started and HLS stream target 1 started.

## Blocker found and fixed

The runbook's original show used `mix-feed-input-add ... program` for input 8.
At first the native daemon refused it at startup in
`apps/freemixd/src/native_sources.rs`:

```text
error: native alias or program/preview feed input 8 is not yet realized
```

The smoke run then used a temporary direct Camera A layer (`10`) workaround.
In the same session, `resolve_native_sources` was fixed so `InputKind::MixFeed`
resolves to a silent retained placeholder (its audio strip is realized and the
native video plan renders committed feed frames), while `InputKind::Alias`
remains explicitly unsupported. The focused daemon test
`native_daemon_starts_a_scene_drawing_a_program_mix_feed` passes, and the
runbook now uses the Program-feed show shape again with the limitation note
removed. The full 30-minute named-host run still remains to be executed.

## Observed results (25-second sample)

- `FREEMIXD_READY` and `FREEMIXD_STATUS_READY` emitted on `127.0.0.1:17630`
  and `127.0.0.1:17631`; `--native-media` stayed alive.
- Both network inputs reached `state=live`, `source_channels=2`,
  `buffer_ms≈200`, `dropped_frames=0` at the first readiness sample.
- After ~25 s: `SourceSync` reported `overruns=23`, `picture_drops=368`
  (input 10) and `371` (input 11), `underruns=0`.
- Pacing telemetry: 1132 frames traced in ~30 s; host lateness was
  `p50=14157.921 ms`, `p95=14926.118 ms`, `p99=14995.220 ms` — the
  software-encoded senders and llvmpipe compositor oversubscribed the 4-vCPU
  sandbox.
- Recording slot desired became `true` (`recording_desired=[true,false]`),
  but during the 25-second window only `program.fmsession` and
  `program.wav.fmsession` appeared; no MP4/WAV payload was produced before
  the daemon was stopped.
- HLS stream target 1 reported `state=Stopped`, `enqueued_pairs=34`,
  `dropped_pairs=817`, with
  `failure=transport:Connect:ffmpeg Video input write failed: timed out`.
- `remote-status`, `remote-diagnostics`, `remote-streams`,
  `remote-record-start` and `remote-stream-start` command syntax worked.

## Not measured / still required

This is not evidence for the 30-minute baseline or any profile threshold:
no named physical host, no hardware GPU, no real capture devices, no egui
Phase B attach (headless sandbox), no 30-minute duration, no decoded
audio/video timeline or A/V offset verification, no memory sampling and no
certified media adapter. Run the corrected runbook for 30 minutes on a named
capable host to record those gates.
