# Rust workspace and crate boundaries

[Specification index](README.md)

## 1. Workspace shape

The workspace favors stable leaf crates and optional adapter crates. It avoids
both a monolith and a crate per struct.

```text
Cargo.toml
apps/
  freemixd/
  freemix-studio/
  freemix-web/
  freemix-cli/
  freemix-plugin-host/
  freemix-dsp-host/
  freemix-capture-node/
crates/
  foundation/
  media/
  gpu/
  io/
  features/
  services/
  ui/
tools/
  xtask/
```

## 2. Foundation crates

| Crate | Responsibility | Forbidden dependencies |
|---|---|---|
| `fm-types` | IDs, rational frame rates, timecode, timestamps, formats, color/audio metadata, small errors | Tokio, wgpu, GUI, FFmpeg, OS APIs |
| `fm-model` | Versioned project/domain configuration and validation | Device SDKs, UI, async runtime |
| `fm-command` | Domain commands, results, events, transactions, inverse intents | Transport and engine runtime |
| `fm-protocol` | Exact-current wire DTOs, contract validation, and codec | Domain implementation details |
| `fm-animation` | Pure keyframe animation: Q16 easing library and presets, clip timebases with exact cross-rate sampling, property tracks and clips, atomic retime/stretch/snap/copy-paste edits, built-in In/Out presets | Everything but `fm-types`; no I/O, async runtime, GUI, or serialization framework |
| `fm-grade` | Pure colour-grading model (white balance, exposure, wheels, contrast, saturation, RGB and hue curves, LUT reference) with typed bounds, the CPU reference evaluator, exact 256-entry stage tables and 3D bake, bounded `.cube` parsing, built-in presets | Everything but std (at most `fm-types`); no GPU, I/O, async runtime, GUI, or serialization framework |
| `fm-script` | `FreeMix` Script (RC-011): the bounded line lexer, recursive-descent parser with source, line, block, and expression bounds, and the deterministic interpreter with instruction, action, variable, string, and wait budgets, whose `wait` suspends a run as bounded, resumable state (`Suspended`, persisted by `fm-persistence`); its only host access is the `ScriptHost` trait (Program and Preview numbers, and one show action at a time) | Everything; no filesystem, network, process, clock, async runtime, GUI, or serialization framework |
| `fm-preset-file` | Strict `.fmpreset` and `.fmgrade` preset files versioned by the project schema: the shared strict JSON reader, the motion and grade encodings `project.json` reuses, embedded or sibling LUT text, plain atomic file reads and writes | Everything but `fm-types`, `fm-animation`, and `fm-grade`; no project model, async runtime, GUI, or serialization framework |
| `fm-capabilities` | Capability descriptors, matching, limits, compatibility reports | Backend implementations |
| `fm-plugin-api` | Versioned WIT and C ABI declarations, opaque handles, ownership rules | Plugin host implementation |

These crates compile quickly and are used by nearly every binary. Keep their
public types small, owned, and independent of a serialization framework where
practical. Wire DTOs convert explicitly to domain types.

## 3. Media crates

| Crate | Responsibility |
|---|---|
| `fm-frame` | Decoded frames, encoded packets, timed data, erased resource leases, memory domains, fences, pools |
| `fm-clock` | Clock domains, mapping, timecode, PTP/genlock interfaces, drift estimation |
| `fm-graph` | Editable graph, validation, capability negotiation, immutable execution plan |
| `fm-scheduler` | Frame deadlines, pacing, queue policy, plan swap, synchronization telemetry |
| `fm-audio` | Sample-accurate audio plan, buses, mapping, built-in DSP, meters |
| `fm-video` | CPU/reference video transforms, rate conversion, deinterlace policies |
| `fm-playback` | File/list/image-sequence transport, seeking, marks, speed, playlists |
| `fm-record` | Recorder coordination, segmenting, repair metadata, ISO/MultiCorder |
| `fm-replay` | Rolling stores, event database, two playback channels, highlights |

`fm-frame` contains safe portable handles plus private backend tokens. It must
not expose `AVFrame`, `GstBuffer`, `ID3D12Resource`, `CVPixelBuffer`, or DMA-BUF
types in its public API.

Its public `ResourceLease` is type-erased and carries only a bridge/resource ID,
memory-domain metadata, synchronization tokens, and release ownership. At the
application composition root, a target-specific external-memory bridge pairs a
producer with `fm-gpu-dx12`, `fm-gpu-metal`, or `fm-gpu-vulkan`. Concrete native
handles remain inside that bridge. This prevents a wgpu dependency/cycle while
still giving frames explicit lifetime and fence semantics.

## 4. GPU crates

| Crate | Responsibility |
|---|---|
| `fm-gpu` | Portable wgpu device/queue facade, pools, fences, capability profile, device recovery |
| `fm-color` | Color transforms, transfer functions, tone mapping, LUT representation, test vectors |
| `fm-compositor` | Layers, overlays, keys, masks, transforms, transitions, DVE, multiview |
| `fm-scopes` | Waveforms, parade, vectorscope, histograms, pixel probe |

One portable `wgpu` backend is built. The per-platform shared-resource and
hardware-encoder crates the original design proposed (`fm-gpu-dx12`,
`fm-gpu-metal`, `fm-gpu-vulkan`) do not exist; a platform bridge and hardware
encode path remain future work (see the roadmap's structural list).

## 5. I/O and codec crates

| Crate | Responsibility |
|---|---|
| `fm-io-api` | Source/sink factories, discovery, formats, clocks, health, hot-plug contracts |
| `fm-codec-api` | Decoder, encoder, demuxer, muxer contracts and capability queries |
| `fm-codec-ffmpeg` | FFmpeg implementation, software codecs, hardware device adapters |
| `fm-io-network` | RTP/RTSP/RTMP, MPEG-TS, HLS/DASH, OMT stream destinations, common network buffering |
| `fm-browser-input` | Isolated browser process, interactive surface/audio, custom CSS, navigation policy |
| `fm-io-srt` | SRT caller/listener/rendezvous and statistics |
| `fm-io-webrtc` | Guests, remote preview, return media, ICE/TURN, data channels |
| `fm-io-omt` | FreeMix's own OMT 1.0: frame codecs, DNS-SD and discovery server/client, subscribe/preview/tally/quality, sender, receiver, and `fm-io-api` input and output adapters |
| `fm-io-windows` | Media Foundation, WASAPI, screen/window capture, virtual devices |
| `fm-io-macos` | AVFoundation, CoreAudio, ScreenCaptureKit, virtual devices |
| `fm-io-pipewire` | libpipewire loaded at run time: the narrow audited `unsafe` boundary reading a shared PipeWire video stream, and its SPA pods |
| `fm-io-linux` | PipeWire, V4L2, ALSA/JACK, Wayland/X11 capture, virtual devices |
| `fm-io-ndi` | NDI send/receive, discovery, and tally through the NDI runtime loaded at run time |
| `fm-io-decklink` | Blackmagic capture/output and key/fill |
| `fm-io-aja` | AJA capture/output and key/fill |
| `fm-io-bluefish` | Bluefish444 capture/output |

Vendor crates are optional and implement FreeMix's own `fm-io-api` contracts.
They load their vendor runtime at run time, with `unsafe` confined to audited
modules as in `fm-io-pipewire`, so no vendor SDK is needed to build and a
missing vendor runtime never prevents the portable build. Only composition
roots depend on them, behind a feature. FreeMix needs no licensed AV-over-IP,
plugin, or capture SDK for any core workflow: OMT is implemented in-tree (`fm-io-omt`), plugins use
`fm-plugin-api`, and device adapters implement `fm-io-api`. A single adapter
may use GStreamer internally if it is the best supported platform route, but
GStreamer types remain private to that adapter.

## 6. Product feature crates

| Crate | Responsibility |
|---|---|
| `fm-switcher` | Preview/program, Mix inputs, transition state, FTB, overlays, triggers |
| `fm-titles` | Title scene model, layout, animation, tickers, clocks, text shaping |
| `fm-data` | Data source adapters, mapping, polling, transforms, cache |
| `fm-social` | Moderated social/chat aggregation and title mapping adapters |
| `fm-automation` | Shortcuts, activators, triggers, macros, schedules, tally derivation |
| `fm-ptz` | PTZ protocol adapters, presets, digital PTZ, joystick intents |
| `fm-telestrator` | Stroke model, collaboration, render layer, undo |
| `fm-guest` | Guest lobby/session state, mix-minus plans, chat, permissions |
| `fm-presentations` | Slide/document import and presentation navigation |
| `fm-virtual-set` | Virtual-set scene model, talent/key bindings, camera/zoom presets |
| `fm-plugin-host-api` | Engine-side plugin lifecycle protocol, the ordered plugin chain, bypass, latency, and per-plugin state snapshots |

These crates express behavior through `fm-command` and graph descriptions. They
do not own devices.

## 7. Service crates

| Crate | Responsibility |
|---|---|
| `fm-engine` | Composition root for authoritative state and media runtime |
| `fm-control` | Command validation, authorization hook, revision log, subscriptions |
| `fm-server` | HTTP/WebSocket/WebRTC signaling, discovery, rate limits |
| `fm-vmix-compat` | Complete documented vMix 29 HTTP/XML/TCP/tally compatibility surface |
| `fm-persistence` | Current-schema projects, journal, asset relink/bundle, secrets references |
| `fm-auth` | Pairing, users, roles, token/certificate lifecycle |
| `fm-plugin-host` | Native process discovery, isolation, IPC, crash handling (no Wasm sandbox) |
| `fm-dsp-host` | Shared-memory real-time DSP hosting, one-block latency contract, deadline and bypass ramp |
| `fm-observability` | Tracing, metrics, health, support bundles, redaction |

`fm-engine` is not a facade that re-exports the workspace. It wires concrete
adapters into narrow registries and owns process lifecycle.

## 8. UI crates and applications

| Package | Responsibility |
|---|---|
| `fm-ui-model` | Replicated snapshot, ordered event reduction, drafts, optimistic state, toolkit-free switching/transition/mixer/output/monitor/input/overlay/playback/title/cue/script/device workflow gates and intents, bounded pending queue |
| `fm-ui-egui` | Native immediate-mode panels, docking, input handling, GPU preview widgets |
| `freemix-studio` | Windowing, worker/reconnect ownership, device bindings, engine supervision/connect flow |
| `freemix-web` | Transport-free semantic control model used by the served pages and tests |
| `freemixd` | Headless composition and service lifecycle, including the served HTML pages |
| `freemix-cli` | Discovery, project validation, commands, diagnostics, support bundles |
| `freemix-plugin-host` | Restricted child process for native plugin loading |
| `freemix-dsp-host` | Dedicated real-time shared-memory audio plugin process |
| `freemix-capture-node` | Per-user-session permission broker and camera/screen/application-audio publisher |

Studio consumes monitor renditions. Keep texture upload local to the selected
shell. UI crates never link capture card SDKs or FFmpeg. The
[Rune plan](implementation-roadmap.md#whats-next) moves reusable state into
`fm-ui-model` and retires `fm-ui-egui` after workflow verification. It adds
no shared widget crate.

## 9. Dependency direction

```mermaid
flowchart BT
    Foundation["foundation"] --> Nothing["std / narrow utility deps"]
    Media["media"] --> Foundation
    GPU["gpu"] --> Media
    IO["I/O + codec adapters"] --> Media
    Features["product features"] --> Media
    Features --> Foundation
    Services["engine services"] --> Features
    Services --> GPU
    Services --> IO
    Daemon["freemixd"] --> Services
    UIModel["UI model"] --> Foundation
    Studio["studio"] --> UIModel
    Studio --> ProtocolClient["protocol client + supervisor"]
    Web["web"] --> UIModel
    Capture["capture node"] --> IO
```

There is no generic “all apps depend on services” rule. `freemixd` selects and
links engine services and heavy backends. Studio links UI, protocol client,
window/preview presentation, and daemon supervision only. Web and CLI link only
their client needs. The capture node links session capture adapters but not the
engine/compositor. This binary-specific DAG is essential to crash isolation and
incremental builds.

Rules enforced by review and a dependency-lint script:

1. Foundation never depends upward.
2. Platform crates are leaves selected by an application.
3. `fm-model` contains no engine handles.
4. `fm-protocol` contains no wgpu, FFmpeg, OS, or UI types.
5. Async traits do not cross into real-time execution.
6. A crate cannot enable another crate’s vendor features transitively without
   the top-level binary choosing them.

## 10. Features and binaries

Example binary feature sets:

```text
freemixd --features ffmpeg,srt,webrtc,vulkan,pipewire
freemix-studio --features local-preview-dx12
freemix-plugin-host --features native-device-plugins
freemix-dsp-host --features vst3
freemix-capture-node --features media-foundation,wasapi,screen-capture
```

These are target feature sets, not current ones. The workspace builds no Wasm
target and no per-platform GPU crate; `freemix-web` is a native library used
by the served pages' semantics and by tests.

Use additive features. Avoid `full`, mutually exclusive hidden defaults, and
features that alter public type layout. `cfg(target_os)` belongs in adapter
selection, not domain behavior.

## 11. Compilation-performance policy

- Workspace resolver 2 or current stable equivalent.
- Small `default-members`: foundation, simulated engine, and common tests.
- Heavy C bindings, GUI, Wasm runtime, web target, and vendor SDKs are opt-in.
- One workspace version per dependency to avoid duplicate builds.
- Trait objects at backend boundaries prevent graph-wide monomorphization.
- Generated protocol/WIT bindings live in dedicated crates and update through
  `xtask`, not scattered build scripts.
- Shaders are validated and reflected once by `xtask`.
- CI uses `cargo hakari`-style feature unification if useful, a feature powerset
  job, and target-specific build jobs.
- Developer profiles use split debug info and incremental compilation;
  production uses thin LTO first, full LTO only when benchmarks justify it.
- Support `sccache` and lld/mold where stable for the target.
- Changing a UI panel must not rebuild codecs, vendor SDKs, or the engine.

## 12. Public API rules

- Public structs use private fields unless they are stable data records.
- Domain errors are typed and actionable; hot paths use compact error codes plus
  out-of-band details.
- `unsafe` requires a safety comment, a narrow module, and targeted tests.
- No global mutable singleton; process-level resources are owned by the
  composition root.
- Avoid `Arc<Mutex<_>>` as an architecture. Ownership and queues are explicit.
- Do not abstract a backend until two implementations or a stable external
  boundary demonstrate the seam.
