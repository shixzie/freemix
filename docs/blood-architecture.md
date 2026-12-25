# FreeMix in Pure Blood — Architecture and Verification Report

Status: living document for the pure-Blood rewrite (`blood/` workspace, branch `blood-rewrite`)
Language/toolchain: Blood `0.0.19` (Anomaly), pre-alpha; store vintage `#c0ae8ad1`
Compatibility contract: protocol **2.200**, project/preset schema **118**, exact current versions only (no legacy migrations)

---

## 1. Overview and status

FreeMix is a GPU-first live production system targeting the vMix 29 Pro/Max feature surface.
This rewrite implements the system in **pure Blood** under `blood/`. The Rust tree it was
ported from (`crates/`, `apps/`, `Cargo.toml`) has been removed from the repository; its last
commit is `40aeab3a`. The crate tables below name its crates so that a port can be traced.

A `.freemix` project is always a **directory bundle** containing `project.json` (schema 118)
plus `journal/journal.log`, `autosave/`, `assets/`, and `titles/`. The wire protocol is frozen
at **2.200**; unsupported versions are rejected with `WireError.UnsupportedVersion` /
`"unsupported_protocol_version"`, never migrated.

What exists today:

- A Blood workspace at `blood/` (`Workspace { members: ["pkgs/*", "apps/*"] }`) with
  ~58 member packages and 6 app packages, plus `pkgs/_deps` anchoring `package.lock`
  (20 verified dependencies) and workspace `http` grants. Pure-Blood libraries cover model,
  protocol, command, engine, persistence/journal, auth, control authority, ingress, server,
  client, TCP transport, all domain features, IO/GPU/network/codec, plugins, UI, web UI,
  host, studio supervisor, observability, and sim.
- Native executables built with `blood build` and exercised as real subprocesses on
  macOS arm64 and Linux x86-64: all six targets — `freemix-cli`, `freemixd`,
  `freemix-studio`, `freemix-capture-node`, `freemix-dsp-host`, `freemix-plugin-host`
  (`blood/dist/` holds local macOS arm64 builds plus `freemix_webui.wasm`, gitignored).
- A Wasm cdylib for the browser control model: `freemix.webui` → ~1.5 MB
  `wasm32-unknown-unknown` artifact with **zero host imports**, verified in Node v26.

Verification evidence is layered and intentionally distinguished:

| Evidence class | What it proves | Examples |
|---|---|---|
| Exhaustive `verify.Model` `.Proved` verdicts | Every reachable state in a bounded model satisfies the encoded invariant/refinement (with negative-control `.Violated` / `ConformDrift` runs where present) | command idempotency/atomicity/lifecycle; switcher invariants; engine history/locks/budgets; UI command/meter/overlay models; plugins quarantine/grants; server slow-consumer; auth pairing/device; persistence recovery |
| Property tests (`std.Tape`, `verify.property`) | Seeded, sampled evidence over generated inputs (not a proof) | SIMD vs scalar audio kernels; compositor band parallelism equivalence; CRLF/CSV round-trips; frame-pool lease rejection; dedup/redaction properties |
| Unit/integration tests | Executable behavior across concrete scenarios and cross-package closure | 1,400 tests across 47 packages + plugin host; 1,718 across 54 packages + apps; 595-test vertical control-stack suite |

Measured verification results (see §6 for reproduction):

- 47 completed packages + `freemix-plugin-host`: `blood check` → `ok: check`;
  single deduplicated `blood test` → **1,400/1,400 passed, 0 failed in 60.5 s** (Daytona,
  Linux x86-64, 32 cores, native package mount).
- 54 completed packages + apps: `blood pkg lock` clean (`20 verified dependencies`);
  `blood check` across all → `ok: check` in **5.19 s**; full `blood test` →
  **1,718/1,718 passed, 0 failed, 0 refused in 76.2 s**.
- After fixing three untested public-helper faults, targeted incremental `blood check`
  over 47 packages took **0.49 s** on an existing store DB.
- Vertical control-stack suite: **595/595 tests** with store cache cleared across
  14 packages.
- **Full clean-workspace cold gate** (all 58 packages + 6 apps in `blood/`, fresh lock and
  fresh store on Daytona Linux, `BLOOD_NO_VERDICT_CACHE=1`): `blood pkg lock` clean
  (`rc=0`); full deduplicated `blood test` → **2,007/2,007 passed, 0 failed, 0 refused**
  in **94.2 s**. Full `blood check` initially caught 4 untested public/test-helper
  read-borrow moves (`studio`/`capture_node`); after `.clone()` fixes, full `blood check`
  across all 64 targets returned **`ok: check`** in **5.2 s**, and all 6 native Linux
  executables and `freemix_webui.wasm` built with `rc=0` (Wasm binary has no import
  section at all — zero imports).
- **Multi-process cross-binary live TCP E2E** (Daytona Linux): real `freemixd` binary
  serving HTTP on loopback was driven by the real `freemix-studio` binary over TCP
  (`preview 4` → `cut` → `preview 2` → `overlay 2 3`): all commands accepted through
  revision 4, daemon status showed `PROGRAM 4 / PREVIEW 2`, bounded shutdown checkpointed
  at revision 4 and exited 0, and daemon lifecycle 2 restarted from the same `.freemix`
  bundle recovering `revision=4, program=4, preview=2` with rotated tokens (viewer `Cut`
  over live HTTP returned HTTP **403**).

Blood `0.0.19` is pre-alpha software (ownership-checker gaps and unaudited crypto/TLS are
upstream caveats); this port treats the compiler as a moving target and documents every
boundary honestly in §7.

---

## 2. How Blood's strengths reshape the architecture

### 2.1 Compile-time effect services replace traits, mocks, and DI

Blood services declare effects in the type system; layers provide implementations and
declare their own `needs`; bundles package swappable compositions. There is no trait-object
registry, mock framework, or runtime DI container. Tests use `provide { Rig } { ... }` and
production composition roots provide the real layers.

Service contracts across the workspace:

| Package | Service contract(s) | Layers / bundles |
|---|---|---|
| `freemix.ingress` | `Authority` (`handshake`, `submit`, `snapshot`, `events_page`) | `Authority.Unavailable` default; `Authority.ControlLive`, `.ControlWith`, `.ControlDefault` in `freemix.control`; `ControlMemoryRig` |
| `freemix.auth` | `AuthGate` (`authenticate`, `authorize`) | `AuthGate.Memory` (empty seed), `.MemoryWith(AuthSeed)`, `.Development`, forwarding `.Enforced`; `AuthDefault` |
| `freemix.persistence` | `ProjectPersistence` (`save_project`, `load_project`, `recover`, `append_accepted`, `append_irreversible`, `checkpoint`, autosave/assets) | `ProjectPersistence.Disk needs { std.sys.Fs }`; `PersistenceDisk` |
| `freemix.caps` | `VideoIn`, `VideoOut`, `Encoder`, `Decoder`, `AudioOut`, `Transport` | `.Sim`/`.Memory`/`.Loopback`; `SimHardware` |
| `freemix.io` | `IoCapture`, `IoInput`, `IoDisplay`, `IoAudioOutput` | `.Memory`, `.Fake`; `IoRig`, `IoMemoryRig` |
| `freemix.gpu` | `GpuDevice` (resources, passes, fences, swapchain) | `.Sim` backed by real byte storage; `SimGpu` |
| `freemix.script` | `ScriptHost` (`program`, `preview`, `act`); `ScriptHostControl` for tests | `ScriptHost.Memory` |
| `freemix.data` | `DataSource` | `.Sim`, `.Memory`; `DataSim` |
| `freemix.observability` | `Telemetry` | `Telemetry.Memory`; `TelemetryRig` |
| `freemix.client` | `ClientTransport` (+ inspection/injection ops) | `.Memory`, `.AuthorityBridge needs { Authority }`; `ClientMemoryRig`, `ClientAuthorityRig`; `.Tcp` in `freemix.transport` (`needs { std.sys.Net }`); `ClientTcpRig` |
| `freemix.plugins` | `ChildProcess` | `ChildProcess.Memory` (deterministic, no OS process) |
| `freemix.host` | `BatchMediaRunner`; `BatchMediaTape` probe | `.Live needs { std.sys.Process }`, `.Memory` |
| `freemix.studio` | `StudioChildHost` (`start_daemon`, `is_alive`, `stop_signal`, `daemon_ready`) | `StudioChildHost.Memory`; `StudioChildHostMemory` |
| `freemix.api` | `ControlApi` (`@derive(http.Api)`), `TokenAuthenticator` | `ControlApiLive needs { Authority, TokenAuthenticator }`; `TokenAuthenticator.DenyAll/.Fixed/.Memory`; `ControlApi.App` |
| `freemix.server` | `SessionServer`, `RolePolicy` | `SessionServer.Memory needs { Authority, RolePolicy }`, `.MemoryWith(core)`; `RolePolicy.DenyAll/.Fixed/.Table`; `ServerDenyRig` |
| `freemix.switcher` / `.playback` / `.audio` | `SwitcherControl`; `TransportService`; `MixOutput` | `.Memory`/`MixOutput.Caps needs { AudioOut }`; `SwitcherRig`, `PlaybackRig`, `AudioRig` |
| `freemix.titles` / `.render` / `.compositor` | `TitleRenderer`; `SceneRenderer`, `ImageFetcher`; `Compositor` | `.Cpu`; `.Cpu` / `.Titled needs { TitleRenderer }`; `ImageFetcher.Offline/.Memory`; `CompositorBundle`, `CompositorMemory`, `SceneRenderer*Bundle`, `RenderRig` |
| `freemix.frame` / `.record` / `.codec` / `.browser` | `FramePoolService`; `RecDiskProbe`; `ProcessBackend`; `BrowserRenderer` | `.Memory`/`FramePoolMemory`; `.Sim`/`RecSimDisk`; `.Sim`; `FakeBrowser` |
| `freemix.clock` / `freemix.host` | `ClockSource`, `DeadlineProvider`; `TokenAuthenticator.FromAuth needs { AuthGate }` | `ManualClockRig`/`SimClockRig`; `AuthBridgeRig` (adapting layer) |

One-line composition swaps are the norm:

```blood
provide { SimHardware } { ... }       // deterministic caps for local tests/CLI
provide { SimPipelineRig } { ... }    // VideoIn.FromSim + VideoOut/AudioOut SimTap over caps
provide { IoRig } { ... }             // IoCapture/IoInput/IoDisplay/IoAudioOutput .Fake
provide { AudioRig } { ... }          // caps.AudioOut.Memory + MixOutput.Caps
provide { TelemetryRig } { ... }      // Telemetry.Memory
provide { AuthBridgeRig } { ... }     // api.TokenAuthenticator.FromAuth over AuthGate
provide { ControlMemoryRig } { ... }  // Authority.ControlDefault + persistence/auth memory
provide { SimGpu } { ... }            // GpuDevice.Sim with real byte-backed storage
```

Layer `needs` composition is what makes the authority seam real: `Authority.ControlLive`
declares `needs { ProjectPersistence, AuthGate }`; `ControlApiLive` declares
`needs { Authority, TokenAuthenticator }`; `SessionServer.Memory` declares
`needs { Authority, RolePolicy }`; `ClientTransport.AuthorityBridge` needs `Authority`;
`TokenAuthenticator.FromAuth` needs `AuthGate`. Helpers only request via `needs`; host
effects are supplied once at the composition root (and layer ops may narrow `fails` rows,
never widen them).

### 2.2 `verify` model checking and `std.Tape` property tests

Each package carries executable evidence, not just examples.

**Exhaustive `verify.Model`** (`init`/`actions`/`step`, optional `check` invariants,
`Named` actions, `Sut` conformance) yields `.Proved` verdicts, often paired with deliberate
mutants that must produce `.Violated` or `ConformDrift` so a proof is not vacuous:

- `switcher`: routing cycles incl. T-bar endpoints, source validity, FTB bounds, overlay
  FIFO ≤64, stinger phase, armed-before-running; `Sut` conformance with `ConformDrift`
  negative control.
- `command` (4 models): idempotency replay before deadline/revision checks, transaction
  atomicity under one revision, terminal lifecycle phases never transition.
- `engine` (4 models): edit history bounds, lock rules, action budgets, undo/redo pruning.
- `audio`: solo/mute/AFV/mix-minus semantics (with negative-control `.Violated`).
- `frame`/`scheduler`: generation-checked pool leases; stale scheduler generations never
  fire; queue/deadline bounds.
- `replay`/`record`: protected segment retention; recorder rotation.
- `script`/`guest`: variable scope and fuel; guest scope boundary.
- `auth` (3 models): pairing one-use/expiry/invalidation, device revocation.
- `server`/`ui`/`control`: slow-consumer durable overflow vs telemetry coalescing;
  command tracker/T-bar/meter/overlay models (4 UI models `.Proved`); receipt ring.
- `plugins`/`gpu`/`ptz`: quarantine safety, stale child generation ignored on PID reuse,
  grants ⊆ policy ceiling (4 plugin models); GPU resource transitions; VISCA-IP queues
  (2 models).
- `model`/`automation`/`persistence`/`data`: lifecycle actions, macro/cue behavior,
  crash-prefix recovery, cache monotonicity.

**Sampled properties** use `@derive(std.Draw)` and `std.Tape` via
`(seed: u64, mut t: std.Tape)` tests or `verify.property(.{ seed, trials }) { ... }`. These
are seeded sample evidence, not proofs: e.g. compositor row-band equivalence, audio
`f32x4` kernels vs scalar, CRLF/CSV/XLSX/ZIP round-trips, redaction leak checks, line
chunking, random GPU DAGs.

### 2.3 Refinement types and contracts at boundaries

Blood refinement types move validity into the type and out of ad-hoc checks:

- `freemix.types`: `Percent` (`u64 where self <= 100`), `BasisPoints`
  (`0..=10000`), `GainMilliDb` (`-96000..=12000`), typed IDs
  (`InputId`, `OutputId`, `BusId`, `ProjectId`, `SceneId`, `LayerId`, `CueId`).
- `freemix.compositor`: `OpacityBp`; overlay channel/source/mix-index bounds validated at
  plan and command boundaries.
- `freemix.command`: `TransactionLen` and bounded transaction commands;
  `freemix.protocol`: exact `ProtocolVersion`, bounded `MAX_LINE_BYTES`,
  `MAX_FIELDS_PER_MESSAGE`, `MAX_LIST_ITEMS`, `MAX_BATCH_EVENTS`; `freemix.daemon_arguments`
  validates flag ranges.
- `freemix.model` / `freemix.preset`: schema 118, field defaults, strict validators
  (`validate_project`, `validate_template`, `validate_plan`, `validate_wire_message`).

Where preconditions exceed what a single refinement can express, the codebase uses
Blood's `requires`/`ensures` contract machinery and explicit `fails { ... }` rows alongside
`Result`-returning validation; the dominant style remains constructive (only construct the
refined type when the guard holds; otherwise `Percent.check(n)` / `fails` outcome).

### 2.4 Illegal states unrepresentable & state-machine enums

The `Door` principle — make illegal states unrepresentable rather than checking them after
the fact — is applied throughout:

- Pairing codes (`PairingCodeValidator`): explicit validity/lifetime/attempt/consumption
  transitions; one-use is a consumed state, not a flag.
- Recorder sessions (`RecorderSession`): `start`/`pause`/`resume`/`rotate`/`begin_stop`/
  `finish_stop`/`failover` accept only legal transitions; manifests/CRC validated on load.
- Client/request/replay lifecycles: `ConnectionState`, `Lifecycle<D, F>` with terminal
  `Realized`/`Failed`/`Superseded`, `TitlePlayback` (`Loaded → Idle/In → OnAir → Out →
  OffAir`), replay modes, and request receipts (`AcceptedReceipt`/`RejectedReceipt`/
  `CommandReceipt`).

### 2.5 Ownership without lifetime annotations, explicit copies, linear handles

- Borrowing is inferred: `view str`, `[T]`, `[u8]`, `mut [u8]` slices need no Rust-style
  `'a` lifetimes, so frame/audio/FFI paths pass views without threading lifetimes.
- Owned buffers are plain values — a zero-refcount 24-byte buffer/vector header, no
  `Rc`/`Arc` wrappers; `RawVideo`/`RawAudio` own bytes/samples directly.
- `@derive(Copy)` is for small value types (IDs, plans, specs, `LayerSpec`); heap-bearing
  values are affine and clone explicitly via `.clone()` (never derived `Clone`).
- Linear resources (`Channel`, `Task`, `Shared`, `Fd`) are consumed/released exactly once.
  `Channel.new(capacity)` is linear (`close` then `release`; capacity `0` is unbounded and
  avoided in bounded engine queues). In `freemix.transport`, `std.os.Fd` handles are wrapped
  per call with `from_raw`/`into_raw` (no `Libc` FFI, no double-close). Rejected ownership is
  returned in outcome enums — `CollectingSink` overflow returns the item,
  `BoundedQueue`/`Channel` return `Full { item }`, `FramePool` returns stale releases intact
  — because `fails` payloads must be `Discard` and cannot hold linear values.

### 2.6 Zero-allocation SIMD, budgets, and data layout

- `freemix.video` and `freemix.compositor` use `std.simd.u8x16.udot` for BT.709 luma
  (`luma_row_simd`) under `@budget(max_heap_allocs: 0)`.
- `freemix.audio` implements `f32x4` gain, mix-accumulate (mono/stereo), peak, sum-of-squares
  and clamp kernels, each verified against scalar references by property tests and tagged
  `@budget(max_heap_allocs: 0)`.
- `@derive(std.SoA)` gives structure-of-arrays layouts for hot rows:
  `LayerSpec` (compositor), `StripMeterRow` and `LayerRenderRow` (`freemix.model`), plus
  `StripMeterRow.SoA`/`LayerRenderRow.SoA` used by UI/meter paths.

### 2.7 Structured concurrency and the VM/native split

- `scope`/`fork`/`all`/`race`/`race_ok`/`with_timeout` structure concurrent work. The
  compositor composes independent row bands with `par_for_chunks_mut` (or scoped forks),
  property-tested equivalent to single-threaded composition.
- Deterministic concurrency tests use `std.tasks.Tasks.Deterministic` + `std.tasks.SimClock`
  and run with `blood test --engine vm` (VM fiber tests). Runtime paths under native
  executables use `PoolTasks` or single-writer loops.
- Practice rule learned during integration: **Tape tests that perform host effects run
  native** (the VM engine does not provide host `Fs`/process effects); deterministic
  scheduler/channel tests are explicitly run on `--engine vm`. `iso_test.sh` accepts
  `-- --engine vm` pass-through.

### 2.8 Derives for wire/HTTP, loopback tests, and pure CLI parsers

- `@derive(std.Json)` covers wire/persistence records (`WireMessage`, `SnapshotMessage`,
  `DurableEventBatch`, `CommandReceipt`, `ProjectDocument`, `CliStatus`,
  `SessionManifestEnvelope`, statistics, document codecs). Field defaults/renames bridge
  exact field names; nested enums keep large messages under enum-variant limits (web UI
  `WebUiMsg` nests `TitleMsg`).
- `@derive(http.Api)` generates the `ControlApi` surface. `ControlApiLive` implements the
  service; `impl http.Status` maps `ApiError` to HTTP status codes
  (400/401/403/404/409/422/429/500/503/504). `http.Call.Loopback` gives socket-free client
  tests; real deployments mount `ControlApi.App` on `http.serve_with`. Verified on Daytona:
  `GET /api/status` + Bearer → 200 JSON; no token → 401
  `{"title":"Unauthorized","status":401}`; `POST /api/switch/cut` with
  `Content-Type: application/json`, `{"expected_revision":null}`, Bearer `smoke-token` → 200
  `{"accepted":true,"id":"api-1","revision":42,"scheduled_frame":null}`; `GET /api` →
  `<vmix><version>29.0.0.1</version>...`; `GET /api?Function=PreviewInput&Input=2` → `OK`.
- CLI parsing is pure and process-free (`parse_args` in `freemix.daemon_arguments`,
  `freemix.capture_node`, `freemix.studio`, and app `args.blood` modules; `--opt value` and
  `--opt=value`). Blood offers `@derive(cli.Command)` for declarative commands; the apps use
  hand-rolled pure parsers for rich aliases/deferred validation with the same testability.

### 2.9 Store-backed incremental compilation and agent workflow

Blood's compiler is store-backed: type checking and test execution are cached per package
DB. Two consequences shaped the project:

- **`blood check` and `blood test` are both required.** Cross-package `blood test` alone
  missed three faults in untested public helpers (`ClientError.from_wire` needed a clone on
  a borrowed param, `CollectingSink.clear` needed a plain `T` bound for `Discard`,
  `sim_run_scenario` missed `?`). Full `blood check` caught them; all were fixed. Tests
  prove executed behavior; `check` proves all exported code type/effect-correct.
- Parallel development uses `blood/tools/iso_test.sh <slug> <folders...>` to copy only the
  named members (plus `_deps`, `types`, `caps`) into a private workspace with its own
  `package.lock` and `store-db`, avoiding parsing other agents' unfinished files. Direct
  runs always pass a unique `--db`.

---

## 3. Package architecture and dependency layers

The workspace is a layered DAG (enforced by Blood package deps and authority checks):

```
foundation     types  caps  model  protocol  command  capabilities  plugin_api
               color  animation  preset  clock  frame  graph  sim
                  |
domain         switcher  audio  video  compositor  playback  record  replay
               titles  automation  script  data  ptz  social  guest
               presentations  telestrator  virtualset  network  codec  browser
               io  gpu  observability  plugins  daemon_*  auth
                  |
engine         engine (pure ShowState reducer/authority/runtime/script bridge)
                  |
state/control  persistence  control  ingress (narrow Authority seam)
                  |
transport      server  api  client  transport
                  |
frontends      ui (pure StudioModel)  webui (Wasm)  studio (supervisor)
               host (adapters)  capture_node  render
apps           freemix-cli  freemixd  freemix-studio  freemix-capture-node
               freemix-dsp-host  freemix-plugin-host
integration    integration (cross-package harness)
```

Key structural rules from the integration ledger:

1. **`freemix.sim` is independent** of engine/persistence/protocol/server (`types` + `caps`
   only): deterministic frames/audio/faults plus `VideoIn.FromSim`, `VideoOut.SimTap`,
   `AudioOut.SimTap`, `SimPipelineRig`.
2. **`ShowState` is pure, separate from `EngineRuntime`.** `ShowState` derives `Eq`,
   `Clone`, `Storable` — deliberately not `std.Json`; `EngineCommand` is pure, while
   `EngineEvent`/`EngineOutcome` derive `std.Json`. Volatile ticks, lifecycle, pending
   realizations, and runtime events live in `EngineRuntime` and never advance durable
   revision. `tick_authority`/`tick_frame` return `TickResult` without bumping revision;
   realization runs per domain (`Preparing → Scheduled → Realized | Failed | Superseded`) on
   its own sequence.
3. **Single-writer authority pipeline.** `freemix.control` owns one
   `CommandState<ShowState, EngineResult>` behind a `Mutex`. Accepted submit: `prepare`
   (replay check first, then deadline/revision/validation) → persist mutation/receipt via
   `ProjectPersistence` (`append_accepted` **before** `commit`) → `engine.commit` → publish
   result before events → append retained `DurableEventBatch` ring (default 512) served via
   `events_page`. Irreversible outcomes persist for audit without moving revision;
   auto-checkpoint runs at 30 commits / 10 s. `tick_control`/`with_now` advance the daemon
   clock without durable revision changes (deadlines only expire if the daemon ticks).
4. **Identity and resync.** `open_control_project`/`new_control_project` bump `state_epoch`
   and `log_id`; the next handshake negotiates `IdentityChanged` and sends a fresh snapshot.
   Gaps/ahead cursors also fall back to snapshot (`NoCursor`, `CursorAhead`,
   `HistoryUnavailable`).
5. **Narrow ingress seam.** `server`/`api`/`client` depend on
   `freemix.ingress.Authority` (handshake/submit/snapshot/events_page), not engine/control.
   `freemix.control` implements `Authority`; `ClientTransport.AuthorityBridge` loops back
   in-process; `freemix.transport` binds TCP lines to `SessionServer` via `std.sys.Net`.
6. **Exact protocol contract.** `freemix.protocol` is frozen at 2.200 with LF-terminated
   JSON line codecs (`\r` rejected, 64 KiB cap, bounded validation). Since `ServerMessage`
   lacks `CommandResult`, `server`/`client` share one canonical envelope
   `{"kind":"command_result","result":...}`; everything else uses protocol line codecs.
7. **Disambiguation.** `freemix.color` is FreeMix's own color/grade/scope package; the
   external Blood `color` dependency is a separate color-math library. `freemix.plugin_api`
   holds versioned contracts; `freemix.plugins` holds host IPC/supervisor/child-host logic.

---

## 4. Complete crate-to-package mapping

Every Rust workspace member (from `Cargo.toml`) maps as follows. Where one Blood package
merges several Rust crates, the merge is explicit. `xtask` has **no** Blood counterpart: it
is Rust repository policy tooling (parity/deps/matrix gates) and is not applicable to the
pure-Blood workspace.

### Foundation
| Rust crate | Blood package(s) / files | Notes |
|---|---|---|
| `crates/foundation/fm-animation` | `freemix.animation` (`blood/pkgs/animation`) | Q16 easing, tracks/clips, atomic edits, presets, snaps |
| `crates/foundation/fm-capabilities` | `freemix.capabilities` | Capability keys/limits/providers/health/registry/compatibility |
| `crates/foundation/fm-command` | `freemix.command` | Counters, envelopes, refusal tokens, `Lifecycle`, `Transaction`, generic `CommandState`; 4 verify models |
| `crates/foundation/fm-grade` | `freemix.color` (`grade_model.blood`, `grade_reference.blood`, `lut.blood`) | Merged into color with `fm-color`/`fm-scopes` |
| `crates/foundation/fm-preset-file` | `freemix.preset` | `.fmpreset`/`.fmgrade`/`.fmshortcuts` schema 118, strict JSON reader, built-ins |
| `crates/foundation/fm-record-doc` | `freemix.record` | Merged with `fm-record`: manifests, CRC32 `FMRC` records, session docs |
| `crates/foundation/fm-model` | `freemix.model` | Project schema 118, validation, audio/routing/scenes/outputs, SoA rows |
| `crates/foundation/fm-protocol` | `freemix.protocol` | Protocol 2.200 wire types, handshake negotiation, line codecs, bounds |
| `crates/foundation/fm-script` | `freemix.script` | Grammar, AST/formatter, interpreter/resume, budgets/limits, project script storage |
| `crates/foundation/fm-types` | `freemix.types` (`types.blood`) | IDs, refinements, frame rates/timecode/formats, raw video/audio, errors |
| `crates/foundation/fm-plugin-api` | `freemix.plugin_api` | Merged with `fm-plugin-host-api`: ABI, grants, manifests, catalog, chain, exchange, `PluginHost`, reference rack |

### Media
| Rust crate | Blood package(s) / files | Notes |
|---|---|---|
| `crates/media/fm-clock` | `freemix.clock` | Manual/sim clocks, deadlines, cadence, drift mapping, timers, TZif |
| `crates/media/fm-frame` | `freemix.frame` | Frame graph IDs/timing, CPU planes, `FramePool` generation leases, preview leases |
| `crates/media/fm-graph` | `freemix.graph` | Editable graph, validation, immutable execution plan, budgets |
| `crates/media/fm-audio` | `freemix.audio` | Mixer, DSP chain, resampling/sync, SIMD kernels, loudness BS.1770, embedded audio, returns/glide, `DspHostChain` |
| `crates/media/fm-playback` | `freemix.playback` | Media transport/service models |
| `crates/media/fm-record` | `freemix.record` | Merged with `fm-record-doc`: WAV, fMP4 boxes, `RecorderSession`, resilient recorder |
| `crates/media/fm-replay` | `freemix.replay` | Rolling segmented catalog, source timelines, clocks/decks, marks/reels, catalog persistence |
| `crates/media/fm-scheduler` | `freemix.scheduler` | Frame pacer, action queue, plan activation generations, bounded queues, scheduler |
| `crates/media/fm-sim` | `freemix.sim` | Sim video/audio generation, fault schedules/scenarios, `SimPipeline`, caps adapter layers |
| `crates/media/fm-video` | `freemix.video` | Frame buffers, YUV/SIMD luma, blending, scaling/transitions, bars, freeze, PPM/PNG, SVG parser (placeholder raster) |

### GPU
| Rust crate | Blood package(s) / files | Notes |
|---|---|---|
| `crates/gpu/fm-gpu` | `freemix.gpu` | Own `GpuDevice` service with `.Sim` real byte-backed simulation, render graph, pools/swapchain/caches |
| `crates/gpu/fm-color` | `freemix.color` | Merged with `fm-grade` and `fm-scopes`: transfer, matrices, tone map, pipelines, LUT/spline |
| `crates/gpu/fm-compositor` | `freemix.compositor` | `RenderPlan`/`LayerSpec`, CPU composition/bands, keying, transitions/stingers, multiview, flatten |
| `crates/gpu/fm-scopes` | `freemix.color` (`scopes.blood`) | Waveform/parade/vectorscope/histogram kernels, `ScopeMonitor` |

### IO
| Rust crate | Blood package(s) / files | Notes |
|---|---|---|
| `crates/io/fm-codec-api` | `freemix.codec` | Codec/container/stream contracts, negotiation, bounded queues |
| `crates/io/fm-codec-ffmpeg` | `freemix.codec` | Pure argv builders, probe parser, throttles, `ProcessSupervisor`, `ProcessBackend.Sim`; real batch runners in `freemix.host` |
| `crates/io/fm-codec-image` | `freemix.video`, `freemix.render` (`image_cache.blood`), external `image` | Still PPM/PNG round-trip, sequence naming, SVG intrinsic parser/placeholder |
| `crates/io/fm-io-api` | `freemix.caps` + `freemix.io` | Frozen caps contracts split into `freemix.caps`; full IO descriptors/lifecycle/services in `freemix.io` |
| `crates/io/fm-io-linux` | `freemix.io` | V4L2 fourcc/format negotiation, sysfs USB/ALSA parsers (ioctl probing omitted: `formats: []`) |
| `crates/io/fm-io-macos` | `freemix.io` | Mac helper frame/audio/discovery codecs and streaming readers (Swift helper not compiled) |
| `crates/io/fm-io-pipewire` | `freemix.io` | SPA pod LE codecs and format negotiation (no live PipeWire sockets) |
| `crates/io/fm-io-network` | `freemix.network` | HLS playlists/ladders/ABR, RTMP headers/URLs/handshake, impairment model |
| `crates/io/fm-io-omt` | `freemix.network` | OMT headers/frames, XML subscribe/settings/tally, DNS-SD wire name/TXT, lifecycle |
| `crates/io/fm-io-srt` | `freemix.network` | SRT URL options, passphrase rules, session FSM |
| `crates/io/fm-io-webrtc` | `freemix.network` | SDP subset, ICE credentials, fingerprints, bandwidth controller, signaling session |
| `crates/io/fm-browser-input` | `freemix.browser` | `BrowserRenderer` contract + `FakeBrowser`, navigation/redirect policy, CSS/cookie profiles |

### Features
| Rust crate | Blood package(s) / files | Notes |
|---|---|---|
| `crates/features/fm-switcher` | `freemix.switcher` | Pure switcher reducer/invariants, `SwitcherControl` service |
| `crates/features/fm-titles` | `freemix.titles` | Templates/scenes/CAS fields, editor, layout/animation, crawl/roll, scoreboard, playback, renderer |
| `crates/features/fm-data` | `freemix.data` | Data values/schemas, CSV/JSON/XML/HTML/feeds, XLSX/ODS, transforms/title mapping, feed manager, `DataSource` |
| `crates/features/fm-automation` | `freemix.automation` | Actions/intents, macros/triggers/schedules/coalescers/control maps/feedback, MIDI/OSC, cue stacks/playlists/shortcuts |
| `crates/features/fm-ptz` | `freemix.ptz` | VISCA codec/queues/transports/sim cameras, fake adapter, control mapping, preset virtual inputs |
| `crates/features/fm-telestrator` | `freemix.telestrator` | Collaborative board, strokes, rasterizer, replay timeline, channel router |
| `crates/features/fm-guest` | `freemix.guest` | Guest lobby/preflight/admit/mix-minus/chat, control manager, grants/rate limiter, scope model |
| `crates/features/fm-presentations` | `freemix.presentations` | Pure-Blood ZIP, PPTX/ODP/PDF probes/importers, navigator, overlay mapping, conversion sandbox state |
| `crates/features/fm-virtual-set` | `freemix.virtualset` | Rational math, homography, camera pose/projection/tracks, scene compile/layer stack |
| `crates/features/fm-social` | `freemix.social` | Aggregator/policy/dedup, moderation desk, canonical `freemix-social-desk 4` codec |
| `crates/features/fm-plugin-host-api` | `freemix.plugin_api` + `freemix.plugins` | Merged into contracts; host supervisor/child-host in `freemix.plugins` |

### Services
| Rust crate | Blood package(s) / files | Notes |
|---|---|---|
| `crates/services/fm-daemon-arguments` | `freemix.daemon_arguments` | `parse_args`, `DaemonCommand`, serve flags, help/version |
| `crates/services/fm-daemon-journal` | `freemix.daemon_journal` | Document registry, journal log/replay, strict file contract |
| `crates/services/fm-daemon-native` | *(no direct Blood package)* | Native GPU/media composition root not ported; seams (`GpuDevice.Sim`, caps, io, capture_node) prepared |
| `crates/services/fm-daemon-render` | `freemix.render` | Scene renderer, title cache, grades, monitor tap, stills, `SceneRenderer` services |
| `crates/services/fm-daemon-statistics` | `freemix.daemon_statistics` | `/proc` parsers, samplers, alert/preflight, frame pacing ring, snapshot |
| `crates/services/fm-daemon-status` | `freemix.observability` + `freemix.server/status.blood` (partial) | Health/alert/registry models; standalone status listener not a separate package |
| `crates/services/fm-overlay-layout` | `freemix.render` (`overlay_geometry`/`overlay_border_px`) + `freemix.compositor` | Overlay geometry shared with compositor transforms |
| `crates/services/fm-daemon-web` | `freemix.api` (`gateway.blood`, `web_certs.blood`), `freemix.webui` (partial) | Gateway routing and cert/TLS metadata models; server-rendered HTML/mDNS/live-LAN/TLS adapters not ported |
| `crates/services/fm-persistence` | `freemix.persistence` | Bundle layout, journal, autosaves, assets, LUT/title stores, recovery, `ProjectPersistence` |
| `crates/services/fm-engine` | `freemix.engine` | `ShowState`, authority, reducer/history, runtime/ticks, script/automation bridges |
| `crates/services/fm-auth` | `freemix.auth` | Role matrix, `Action` authorization, pairing/device registry/limiter, `AuthGate` |
| `crates/services/fm-control` | `freemix.control` | `ControlCore`, 22 payload mappings, permissions, `Authority` layers, persistence ops, project folding |
| `crates/services/fm-server` | `freemix.server` (+ `freemix.ingress`, `freemix.transport`) | `SessionServer`, `RolePolicy`, core/dispatch/outbound; extracted `Authority` seam and TCP line server |
| `crates/services/fm-client` | `freemix.client` (+ `freemix.transport`) | `ClientSession`, `Replica`, `ClientTransport` (`.Memory`/`.AuthorityBridge`); `.Tcp` in transport |
| `crates/services/fm-observability` | `freemix.observability` | Metrics/histograms/windows, health/alert engine, redaction, event log, support bundle, `Telemetry` |
| `crates/services/fm-plugin-host` | `freemix.plugins` + `blood/apps/freemix-plugin-host` | FMPI IPC, discovery, negotiation, `ChildProcess.Memory`, `Supervisor`, child host, native binary |
| `crates/services/fm-dsp-host` | `freemix.audio` (`dsp_host.blood`) + `blood/apps/freemix-dsp-host` | `DspHostChain`, `FMDH` binary IPC, native binary |
| `crates/services/fm-vmix-compat` | `freemix.api` (`vmix_*.blood`) | vMix HTTP translate/execute/XML/XPath and pure TCP session handlers |
| `crates/services/fm-title-render` | `freemix.titles` (`render.blood`) + `freemix.render` (`image_cache.blood`) | Title renderer and image cache/catalog |

### UI
| Rust crate | Blood package(s) / files | Notes |
|---|---|---|
| `crates/ui/fm-ui-model` | `freemix.ui` | Pure `StudioModel` reducer, slices, 4 verify models `.Proved` |
| `crates/ui/fm-ui-egui` | *(not ported as egui)* | Pure model lives in `freemix.ui`; `freemix-studio` is a terminal operator console over it; native egui shell is a future frontend |

### Apps and tools
| Rust path | Blood path | Notes |
|---|---|---|
| `apps/freemix-cli` | `blood/apps/freemix-cli` (`entry: freemix_cli_main.main`) | Local show lifecycle + demo; 31 own / 671 closure tests |
| `apps/freemixd` | `blood/apps/freemixd` (`entry: freemixd_main.main`) + `freemix.control`/`persistence`/`api` | Headless daemon composition (verified HTTP TCP serve + schema-118 checkpoint/restart) |
| `apps/freemix-studio` | `blood/apps/freemix-studio` (`entry: freemix_studio_main.main`) + `freemix.studio` supervisor library | Operator console over `freemix.ui` + HTTP; verified `--demo` |
| `apps/freemix-web` | `freemix.webui` (`blood/pkgs/webui`) + `freemix.api` gateway | Rust Wasm control model ported to Blood Wasm cdylib; no separate app package |
| `apps/freemix-plugin-host` | `blood/apps/freemix-plugin-host` (`entry: freemix_plugin_host_main.main`) | FMPI stdio child host; exit codes 0/2/3/4 |
| `apps/freemix-dsp-host` | `blood/apps/freemix-dsp-host` (`entry: freemix_dsp_host_main.main`) | `FMDH` audio DSP host; `--self-test` JSON |
| `apps/freemix-capture-node` | `blood/apps/freemix-capture-node` (`entry: freemix_capture_node.main`) + `freemix.capture_node` library | 63/63 tests, `--sim` 30/30 frames healthy, broker JSON wire |
| `tools/xtask` | *(none)* | Rust repo policy tooling; not applicable to pure Blood |

Blood-only packages with no single Rust crate ancestor: `freemix.caps` (frozen capability
service contracts), `freemix.ingress` (Authority seam), `freemix.transport` (TCP line
sockets), `freemix.integration` (cross-package suites), `freemix.capture_node` (library
extracted from the capture-node app), `freemix.host` (host adapter boundary), and
`freemix.plugins` (host runtime extracted from plugin-host code).

---

## 5. Key end-to-end flows

### 5.1 Local CLI show lifecycle (`freemix-cli`)

Entry: `freemix_cli_main.main` (stdout/stderr capture, exit codes 0/1/2) → `run_cli(args)`
(`needs { std.sys.Fs }`) → `parse_args` pure parser.

- `new <show.freemix> [--name]`: `default_project(name)` builds a validated four-input
  simulated schema-118 project (program 1, preview 3); `save_session_manifest` writes the
  `.freemix` directory bundle's `project.json`.
- Mutations (`preview <id|name>`, `cut`, `fade [frames]`): `load_session` runs
  `recover_bundle` (journal replay + autosave rules) → `ShowState.from_project` →
  `restore_authority(show, epoch, revision, event_sequence, receipts)` →
  `apply_engine_command` wraps the `CommandEnvelope`/`EngineCommand` → `engine.prepare` →
  persist accepted mutation/receipt (`append_accepted`; refusals `append_refusal`) →
  `engine.commit` → save updated `project.json`. `fade` advances `apply_ticks`/`tick_frame`
  to completion (default 30 frames) before persisting.
- `status <show.freemix> [--json]`: `build_status` → `CliStatus` (`@derive(std.Json)`) or
  `status_human`.
- `render <show.freemix> <out.ppm|png> [--width --height --target program|preview]`: loads
  the session, builds source frames (`source_frame_for_input`/`solid_frame` from
  `freemix.sim`), renders via `freemix.render` (`SceneRenderer`/compositor) and encodes
  P6 PPM or PNG via `encode_still`/`freemix.video`+`image`. Default 640×360; verified
  691,215-byte PPM (`P6\n640 360\n255\n` + 640×360×3 RGB bytes, 75% bars) and valid PNGs.
- `demo <show.freemix> [out]`: refuses existing bundle, then create → save → reload →
  preview 2 → cut → preview 3 → fade 4 → reload → render Program. Verified artifacts:
  `project.json` 19,184 bytes, `journal/journal.log`, rendered image.

Cross-invocation persistence is the proof: every process reloads from disk, restores
authority revision from the journal, and writes back through `freemix.persistence`.

### 5.2 Remote operator flows

**HTTP operator console (`freemix-studio`)**

`freemix_studio_main.main` parses flags (`--url` default `http://127.0.0.1:9000`,
`--token`, `--role` default operator, `--demo`/`--sim`, `--once`, help/version). The console
sits on the real `freemix.ui` `StudioModel` reducer:

1. Input line maps to a `StudioMsg`; `update(model, msg)` returns `UiStep { model, commands,
   notices, refused }`.
2. Gate checks (`studio_gate` and slices) run before I/O: a refused step never hits HTTP
   (`--demo` reports 1 gate refusal).
3. Accepted steps emit protocol `CommandPayload`s or local panel intents. `StudioHttp`
   (`StudioHttp.Live(base)` using `http.Client` with `ClientFetchConfig { allow_http: true,
   allow_private_ips: true }` + `http.DnsLookup`; `.Memory` + `StudioHttpMemoryCtrl` for
   tests) sends the mapped HTTP route: `/api/switch/preview` `{"input":N}`,
   `/api/switch/cut` `{"expected_revision":null}`, `/api/switch/transition`
   `{"kind":"fade","duration_ms":1000,"input":null}`, `/api/overlays`
   `{"channel":2,"source":4,"active":true,"duration_ms":40}`, `/api/status` snapshots, and
   FTB via `/api?Function=FadeToBlack` (accepts `OK` text or `Error:`).
4. Responses reconcile through `StudioMsg.CommandResult` / `apply_command_result` or
   `apply_server_message(..., ServerMessage, now_ms)` with `/api/status` snapshots.

Verified `--demo`: `12 HTTP calls, 4 accepted commands, 1 rejected command, 1 gate refusal,
final rev 7` exit 0; live HTTP stub test verified Bearer header and exact JSON bodies.

**Native session flow (client ↔ TCP ↔ server ↔ authority)**

1. `ClientSession` drives `ConnectionState` (`Disconnected → Connecting → Handshaking →
   Synchronizing → Ready`, plus `Reconnecting`/`ResyncRequired`/`ProtocolMismatch`/
   `Failed`/`Closed`) using explicit `now_ms` and `backoff_ms`. `ClientTransport.Tcp`
   (`freemix.transport`, `needs { std.sys.Net }`), `.AuthorityBridge`, or `.Memory` yields
   complete LF-terminated lines; command `id` + `idempotency_key` stay stable across
   retries.
2. `TcpLineServer` (`tcp_server_open`/`tcp_server_step`/`tcp_server_close` over
   `std.sys.Net`) splits lines with partial-write-safe buffers and feeds `SessionServer`
   (`submit_client_line`, `tick`, `take_outbound`, `enqueue_command_result`, `mark_ready`),
   which dispatches through `ServerCore`/`dispatch_line` (`needs { Authority }`) with
   `RolePolicy` admission/roles and per-session rate limits.
3. `Authority` is implemented by `freemix.control` (`ControlLive`/`ControlWith` over
   `ControlCore`, `needs { ProjectPersistence, AuthGate }`): `control_handshake` negotiates
   role/permission meet and snapshot vs resume; `control_submit` authorizes via `AuthGate`
   → maps `CommandPayload` → `engine.prepare` → persist accepted/irreversible →
   `engine.commit` → retains durable batches; `control_events_page` serves them.
4. Results use the canonical envelope `{"kind":"command_result","result":...}` (protocol
   2.200 `ServerMessage` lacks a `CommandResult` variant); events/snapshots use
   `protocol.encode_server_line`. `ClientSession` applies snapshot, `EventMessage`,
   `RevisionDelta`, `DurableEventBatch`, and gap resync (`apply_gap`); optimistic
   `SelectPreview` reconciles on ack/snapshot; heartbeats use server `Heartbeat` + client
   `HeartbeatAcknowledgement`.
5. Slow consumers: telemetry coalesces latest-wins without evicting durable records;
   durable overflow moves the session to `Draining` (`DurableOverflow`) rather than
   dropping a durable result.

The vertical control-stack suite (595/595 tests across 14 packages with the store cache
cleared) exercises exactly this path end-to-end: handshake→Ready, command persistence,
`CommandResult` reconciliation, durable batch broadcast, Viewer `forbidden`/`PermissionDenied`
denial vs Operator acceptance, crash restart recovery, post-restart idempotency receipt
replay with zero revision change, `IdentityChanged` resync on epoch bump, and random
command monotonicity.

### 5.3 Real-time media, script, automation, and render tick flow

1. **Tick without durable mutation.** `tick_authority`/`tick_frame` advance
   `EngineRuntime`/`ShowState.current_frame`, clocks, transitions, overlays, playback, and
   title phases, returning `TickResult { events, diagnostics, script_work, runtime_events }`
   and never bumping the durable revision. `tick_control(frame, now_ms)` advances the
   daemon clock so deadlines expire and `submit` sees current time.
2. **Scripts.** Suspended script state lives in `ShowState.script_runs`. On due frames the
   engine resumes via `freemix.script.resume` after tamper-checked suspension validation;
   `ScriptHost` exposes `program()`/`preview()` and executes `act(ScriptAction)`.
   `script_action_to_command` maps 17 action variants to `EngineCommand` (Page and Clock
   `SetPreset` are explicit `Unavailable`); `run_script_actions` enforces the per-tick
   script budget of **64**; `record_script_wait` stores waits.
3. **Automation/cues.** `MacroController.poll`, `TriggerEngine.poll`, `ScheduleSet.poll`,
   `PlaylistRunner.poll` emit `Intent`s; `automation_action_to_command`/`intent_to_command`
   map them to engine commands and `run_intents` enforces the per-tick automation+cue budget
   of **32** (`CueBudgetExhausted`). `FeedbackRouter.drain_tick` emits rate-budgeted
   deduplicated MIDI/OSC feedback; `ControlMap` tracks device generations.
4. **Render.** `SceneRenderer.render_target` selects `Program`, `Preview`, `CleanProgram`,
   `Multiview`, or `Display`. `plan_scene_render`/`assemble_scene_plan` compile a
   `compositor.RenderPlan` with `SlotNeed`s and overlays; `CleanProgram` strips all overlay
   channels and overlay-included scene layers (property-tested). Titles use
   `freemix.titles.render_scene_at` cached in `TitleRenderCache`; images use
   `ImageFetcher` (`Offline`/`Memory`) into `TitleImageCache` (LRU byte/entry budgets,
   positive/negative TTL anti-storm). Grades use `CompiledGradeCache` keyed on
   `(scope, owner, version, fingerprint)`; missing sources follow `MissingSourcePolicy`
   (bars, black, or fail). `Compositor.compose_band`/`compose_rows` process independent row
   bands (scoped forks or `par_for_chunks_mut`); `render_and_present(output, plan, inputs)
   needs { Compositor, VideoOut }` presents the result. `MonitorTapSlot` hands off
   latest-wins depth-1 monitor frames; `ScopeFeedState` cadence-gates scope analysis.

### 5.4 Simulated vs native composition bundles

| Concern | Simulated / test bundle | Native / production seam |
|---|---|---|
| Capabilities | `SimHardware` (`VideoIn.Sim`, `VideoOut.Memory`, `Encoder.Sim`, `Decoder.Sim`, `AudioOut.Memory`, `Transport.Loopback`) | TODO native layers behind same services; `caps` contracts unchanged |
| Pipeline | `SimPipelineRig` (`VideoIn.FromSim`, `VideoOut.SimTap`, `AudioOut.SimTap`) | Real capture/output drivers via `freemix.io` layers |
| IO | `IoRig` (`.Fake`), `IoMemoryRig` | OS capture/display/audio layers (V4L2/PipeWire/AVFoundation/CoreMedia not wired) |
| Audio | `AudioRig` (`AudioOut.Memory` + `MixOutput.Caps`) | Native audio device layer |
| GPU | `SimGpu` (`GpuDevice.Sim`, real byte storage) | Native wgpu/Metal/Vulkan/D3D backends behind `GpuDevice` |
| Compositing | `CompositorMemory` / `CompositorBundle` (`Compositor.Cpu`) | GPU compositor behind `Compositor` |
| Render | `RenderRig`, `SceneRendererBundle`, `SceneRendererTitledBundle`, `ImageFetchOffline` | Host media adapters via `ImageFetcher`/`BatchMediaRunner` |
| Persistence | `provide { std.sys.MemFs }` + `ProjectPersistence.Disk` | Real `std.sys.Fs` + `ProjectPersistence.Disk` |
| Auth/API | `AuthBridgeRig`, `TokenAuthenticator.Memory/Fixed`, `ControlMemoryRig` | `AuthGate.MemoryWith(seed)` + real token bindings (crypto caveat §7) |
| Client/server | `ClientMemoryRig`, `ClientAuthorityRig` (socket-free), `ServerDenyRig` | `ClientTcpRig` over `std.sys.Net`; `TcpLineServer`; `http.serve_with` |
| Clock | `SimClockRig`, `ManualClockRig` | Host clock/timer layers |
| Plugins | `ChildProcess.Memory`; apps verified via subprocesses | OS interactive child process requires a layer beyond run-to-completion `std.sys.Process` |
| Recorder disk | `RecSimDisk` (`RecDiskProbe.Sim`) | Real free-space probe layer TODO |
| Studio supervision | `StudioChildHostMemory` | Production `.System` layer TODO |

---

## 6. Verification report and reproduction

All commands below use the Blood toolchain only. **Never run `cargo`, `rustc`, or `xtask`.**

```sh
export PATH="$HOME/.blood/bin:$PATH"
cd blood
```

### Targeted check/test

```sh
blood check --db /tmp/blood-db-freemix pkgs/engine pkgs/control pkgs/persistence
blood test  --db /tmp/blood-db-freemix pkgs/engine
blood test  --engine vm --db /tmp/blood-db-freemix pkgs/scheduler
BLOOD_NO_VERDICT_CACHE=1 blood test --db /tmp/blood-db-freemix pkgs/server
```

- Bare workspace `blood check`/`test` loads **all** members and fails on any WIP/empty
  sibling; always pass explicit package paths (no `--all-reaching` on a bare target).
- Run **both** `blood check` (all exported code) and `blood test` (executed tests). Tests
  missed three untested public-helper faults that `check` caught.
- Use a unique `--db` per worker. Never run `blood pkg add`/`lock`/`fetch`/`remove`/`update`
  in the shared workspace; committed `package.lock` + `_deps` anchor the 20 verified
  dependencies and grants (locking happens in isolated/Daytona copies).

### Isolated per-package / Wave-2 testing

`blood/tools/iso_test.sh <slug> <member-folders...> [-- extra args]` copies `_deps`,
`types`, `caps`, and the named members (from `pkgs/` or `apps/`) into a private workspace
with its own lock and store DB. Include every internal dependency folder for multi-package
suites:

```sh
blood/tools/iso_test.sh switcher switcher                     # single package
blood/tools/iso_test.sh control-stack control engine persistence auth model switcher \
  command protocol ingress script automation titles playback   # control closure
blood/tools/iso_test.sh integration integration server client protocol ingress control \
  persistence auth engine model command switcher script automation titles playback
blood/tools/iso_test.sh scheduler scheduler clock -- --engine vm  # VM-only tests
```

In practice each package's suite was verified locally through `iso_test.sh` (many with
`BLOOD_NO_VERDICT_CACHE=1`), including `verify` model checks with `.Proved` verdicts and
negative-control `.Violated`/`ConformDrift` tests.

### Cross-package verification results (measured)

- **47 packages + `freemix-plugin-host`** (Daytona `/work/wave1`, Linux x86-64, 32 cores,
  Blood 0.0.19, native package mount): `blood pkg lock` reported `20 verified dependencies`;
  `blood check` over all selected packages/app returned `ok: check`; one deduplicated
  `blood test` returned **`picked=1400 executed=1400 passed=1400 failed=0 skipped=0
  refused=0`** in **1m0.5s**.
- **54 packages + apps**: `blood pkg lock` clean (`20 verified dependencies`); `blood check`
  across all returned `ok: check` in **5.19s**; full `blood test` returned **1,718/1,718
  passed, 0 failed, 0 refused** in **76.2s**.
- After fixing the three untested-helper faults, targeted incremental `blood check` over
  47 packages took **0.49s** on an existing store DB.
- **Vertical control stack**: 595/595 tests with the store cache cleared across 14 packages.

### Building native executables

From `blood/` (entries are the exact `entry` fields in each `package.blood`):

```sh
blood build --db /tmp/blood-build-db freemix_cli_main.main -o /tmp/freemix-cli-blood
blood build --db /tmp/blood-build-db freemixd_main.main -o /tmp/freemixd-blood
blood build --db /tmp/blood-build-db freemix_studio_main.main -o /tmp/freemix-studio-blood
blood build --db /tmp/blood-build-db freemix_capture_node.main -o /tmp/freemix-capture-node-blood
blood build --db /tmp/blood-build-db freemix_plugin_host_main.main -o /tmp/freemix-plugin-host-blood
blood build --db /tmp/blood-build-db freemix_dsp_host_main.main -o /tmp/freemix-dsp-host-blood
```

Verified smoke surface (Mach-O arm64 on macOS unless noted):

- `freemix-cli`: `demo`, `new`, `status [--json]`, `preview`, `cut`, `fade`, `render`
  persisted across separate invocations; 31 own / 671 closure tests.
- `freemix-plugin-host`: FMPI 17-byte framed stdio IPC; `--demo` lifecycle + reference rack
  DSP; exit codes 0 ok, 2 usage, 3 protocol/truncated/lifecycle conflict (fatal reply first),
  4 stdio; flags `--help`, `--version`, `--mode native|wasm`, `--once`.
- `freemix-dsp-host`: `FMDH` binary IPC with f32 LE interleaved audio over `DspHostChain`
  (one-block latency, deadline bypass, quarantine/recover); `--self-test` JSON matches
  reference peak `0.27051791548728943`; flags `--block-frames`, `--channels`,
  `--deadline-us`, `--demo`, `--help`, `--version`.
- `freemix-capture-node`: 63/63 tests; `serve --session-id demo --endpoint local.sock
  --sim` → 30/30 frames, `health=healthy`; `--help`/version exit 0, bad args exit 2.
- `freemix-studio`: `--demo` → `12 HTTP calls, 4 accepted commands, 1 rejected command,
  1 gate refusal, final rev 7`, exit 0; live HTTP stub verified Bearer + JSON bodies.
- `freemixd`: `freemixd serve <show.freemix> --sim --port N [--listen IP] [--token T]
  [--viewer-token V] [--diagnostic-stop-after 3s|--once]` plus `help`/`--help` and
  `version`/`--version` (exit 0). Usage errors exit 2; missing bundle path exits 2;
  `--native-media` exits 2 with `"native media requires native providers not enabled in
  this pure-Blood build"` rather than faking native runtime. Default tokens: `--token`
  `dev-token` (Operator) and `--viewer-token` `dev-viewer-token` (Viewer); `--token` and
  `--viewer-token` must differ. Composition in `blood/apps/freemixd/main.blood`: parses
  via `freemix.daemon_arguments` (+ `--token`/`--viewer-token` pre-parser), creates a
  schema-118 4-input default bundle if `project.json` is absent or loads it untouched if
  present, recovers `ControlCore` with `recover_control_core` under
  `ProjectPersistence.Disk` + `AuthGate.Memory`, mounts `DaemonControlLayer(core)`
  (`Authority` + `DaemonMaintenance` sharing one mutex) + `TokenAuthenticator.Memory` +
  `ControlApiLive` + `ControlApi.App` via `http.serve_with` on a real IPv4 TCP listener,
  and on bounded/graceful stop runs `DaemonMaintenance.checkpoint()` (manifest rewrite +
  journal compaction with receipts) before exiting 0. Verified in two real TCP lifecycles
  locally on macOS and cross-binary with `freemix-studio` on Daytona Linux (status 200,
  missing token 401, operator Preview/Cut 200, vMix `OK`/XML 200, viewer Cut 403 after the
  `"forbidden"` status mapping fix, rotated tokens honored on restart and old tokens 401,
  schema 118 persisted and recovered).

### Building and loading the Wasm web UI

```sh
blood build freemix.webui --target wasm32-unknown-unknown --emit cdylib -o freemix_webui.wasm
```

- Only `wasm32-unknown-unknown` is supported. Linking requires `wasm-ld`: `/usr/bin/wasm-ld`
  on Linux, or set `BLOOD_WASM_LD` to an LLVM `wasm-ld` driver (on macOS a linker-only
  shim wrapping LLVM was used; no Rust code is compiled by the linker shim).
- Verified artifact: 1,552,253 bytes, **zero host imports**; exports `memory`,
  `blood_alloc`, `blood_free`, `fm_web_version`, `fm_web_initial_state`,
  `fm_web_reduce_json`, `fm_web_encode_command`, `fm_web_tally_light`, `fm_web_fade_phase`,
  `fm_web_duration_frames`, `fm_web_mix_gain`.
- Verified in Node v26: `fm_web_initial_state` returned a 6307-byte JSON state;
  `fm_web_reduce_json` round-tripped `result.state` and `result.effects`.
- JS sees `u64`/`i64` as `BigInt`; convert signed return codes with `Number(...)`
  (byte count, or `-1` invalid UTF-8, `-2` JSON decode, `-3` output buffer too small,
  `-4` invalid command code). `[u8]` arguments pass as `(ptr, size)`. Recreate typed-array
  views after memory growth and call `__wasm_call_ctors` if present.

Host loop sketch:

```js
const bytes = require("fs").readFileSync("freemix_webui.wasm");
const { instance } = await WebAssembly.instantiate(bytes, {});
instance.exports.__wasm_call_ctors?.();
const ex = instance.exports;
const u8 = () => new Uint8Array(ex.memory.buffer);   // rebuild after memory growth
const alloc = n => Number(ex.blood_alloc(BigInt(n)));
const text = (p, n) => new TextDecoder().decode(u8().slice(p, p + n));

let cap = 65536, out = alloc(cap);
let n = Number(ex.fm_web_initial_state(out, cap));   // i64 -> Number
if (n < 0) throw new Error(`initial_state error ${n}`);
let stateJson = text(out, n);                         // store across messages
// Per operator message: write stateJson + msgJson into wasm memory, call
// fm_web_reduce_json(statePtr, stateLen, msgPtr, msgLen, out, cap) -> byte count,
// store result.state, render state.presented_view, execute result.effects
// (send effects to daemon as wire CommandMessage; feed replies back via CommandResult).
// Release wasm allocations with blood_free using its exported signature.
```

---

## 7. Honest coverage and security boundaries

### 7.1 Blood 0.0.19 is pre-alpha

Upstream Blood (`anomalyco/blood`) warns of ownership-checker gaps and unaudited crypto/TLS;
do not use Blood crypto/TLS for Internet-facing production without a vetted provider.
`freemix.auth`'s `TokenDigest.sim_from_token` and pairing-code generation are deterministic
**simulation placeholders** (as documented by their author): production must inject real
random tokens and audited SHA-256 (or an external audited module). `freemix.api`
`TlsMetadata.Sim` is simulated certificate/TLS metadata only (no real TLS listener).
`AuthGate.Memory` has an empty production seed; use `.MemoryWith(AuthSeed)` for real
credentials.

### 7.2 Hardware, OS, and FFI boundaries

These remain behind service seams with deterministic simulation layers; no live hardware
driver or FFI path was claimed:

- OS capture devices: `freemix.io` models V4L2 negotiation, sysfs/ALSA parsing, macOS
  helper codecs, and PipeWire SPA pods; ioctls are out of Fs-only scope (`formats: []`),
  PipeWire sockets are not connected, AVFoundation/CoreMedia helpers are not compiled.
- GPU: `freemix.gpu.GpuDevice` is FreeMix's own service (external `gpu.Gpu` linear handles
  cannot be constructed outside that package). `.Sim` uses real byte storage for
  uploads/copies/texture reads and row-pitch handling; Metal/Vulkan/WGPU drivers are not
  wired. `freemix.compositor` is the CPU reference compositor.
- Codecs: `freemix.codec.ProcessBackend` is `.Sim`; FFmpeg argv/probe/supervisor logic is
  pure. `freemix.host.BatchMediaRunner.Live` runs batch tools via
  `std.sys.Process.run_status` (run-to-completion), not adapted to streaming
  `ProcessBackend`; live streaming pipes are not wired.
- Plugins: `freemix.plugins.ChildProcess` has `.Memory` only — Blood 0.0.19's public
  `std.sys.Process` exposes run-to-completion `run_status`, not interactive stdio
  streaming. The plugin-host binary itself was verified as a real subprocess.
- Studio: `StudioChildHost` has only `.Memory`; no production `.System` layer.
  Presentations: PDF rasterization/LibreOffice spawn are host-adapter boundaries
  (`OfficeConverter` is pure discovery/args/timeout state). `RecDiskProbe` has `.Sim`
  scripted free space/faults; real probe is TODO. Only `FakeBrowser` implements
  `BrowserRenderer`.

### 7.3 Known domain gaps (from package handoffs)

| Area | Gap / honest behavior |
|---|---|
| SVG / images | No `resvg`: `freemix.video` parses intrinsic size and produces a documented deterministic placeholder raster. Title image slots draw a tinted placeholder until the image upload catalog supplies pixels. |
| Titles | Rotation is ignored by the raster painter; text uses the built-in 5×7 bitmap font, not arbitrary fonts. |
| Protocol surfaces | `CommandPayload` has no mixer gain/audio-mute variants, so mixer-panel edits stay local in `freemix.ui` until the protocol carries them (switching, `SetOverlay`, `SetFadeToBlack`, playlist/reel/record/stream do map). `ServerMessage` has no `CommandResult`/`Heartbeat` variant, hence the canonical line envelope for command results; server sends `Heartbeat`, client replies `HeartbeatAcknowledgement`. |
| vMix compatibility | Unmapped HTTP/TCP functions return honest `Error:`/`Unsupported` instead of fake `OK`. `ControlApi` mounts vMix HTTP at `/api` and `/vmix` on the control listener; `freemixd` options reject unmounted `--vmix-listen`/`--vmix-port`/`--status-listen` flags with explicit messages. RTMP full chunk payload assembly and AMF codec are not ported. |
| Control roles/commands | `protocol.Role.Replay` handshake is refused with `role_denied` (no `fm-auth` Replay role). Reels, paged requests, scheduled-playlist/script-position commands are explicitly refused (`unsupported_command`, `reel_unsupported`, `paged_unsupported`) rather than faked. |
| Replay | Event DB and highlight reels are not persisted in the catalog file; binding profiles and export-queue FSMs are omitted; A/B decks match source behavior. |
| Network | OMT uses a pure DNS wire model (`OmtDnsName`/`OmtDnsTxt`) rather than an `mdns_sd` daemon. |
| Audio | `SourceSyncState` is mono only; dynamic plugin loading is not ported. (BS.1770 loudness, 16-channel embedded SDI/HDMI audio mapping, and return-graph/glide extensions were added.) |
| Script/automation | Script `Page` and `Clock SetPreset` actions map to explicit `Unavailable`; per-tick budgets cap script 64 / automation+cue 32. |
| Daemon | `fm-daemon-native` (GPU/media native runtime), standalone status listener, server-rendered HTML/TLS/mDNS/live-LAN pages are not ported as separate packages. `freemixd` runs simulated/deterministic control authority over real HTTP sockets with crash-safe persistence; it intentionally rejects `--native-media` and unmounted native TLS/mDNS/status-listener flags rather than silently ignoring them. |
| Web UI | `freemix.webui` is a pure reducer + Wasm cdylib only (`wasm32-unknown-unknown`); no native windowing or browser shell is included here. |

### 7.4 Rust tree retention and repository hygiene

- The original Rust tree (`crates/`, `apps/`, `Cargo.toml`, `rust-toolchain.toml`, `xtask`,
  docs/parity files) stays on branch `blood-rewrite` as read-only domain reference; `blood/`
  is the complete new workspace. Do not remove the Rust tree now; removal waits for an
  approved cutover.
- `blood/.gitignore` ignores `.blood/`, `*.wasm`, `*.o`, `*.dll`, `*.exe`. `.blood/` is a
  local compiler store/package-mount cache: never commit it, especially an untrusted store
  (security boundary per Blood docs). Keep `pkgs/_deps` committed — it anchors
  `package.lock` and workspace grants.
