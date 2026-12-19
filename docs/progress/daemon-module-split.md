# Daemon module split plan (Roadmap Step 5)

This plan covers the first part of roadmap step 5: split project operations and
data polling out of `sessions.rs`, keep scheduling, fairness and admission
together, and separate project planning, audio and GPU responsibilities inside
`fm-daemon-native`. It is an extraction plan only: no new Cargo packages or
dependencies, no wire/schema changes, and no behaviour changes in the first
passes.

## Status (2026-12-17)

- **Step 1 done in source — `sessions::project_ops`.** `ProjectOperations`
  (with `ProjectContext`) now owns the project bundle reply channel and
  in-flight counter, and the recovery status/autosave/save and switch
  staging/reply code moved out of `sessions.rs` into
  `apps/freemixd/src/sessions/project_ops.rs` (538 lines). Admission, peer
  lookup/queueing, `DispatchError` mapping, `process_shutdown` and loop
  ordering stayed in `sessions.rs`.
- **Step 2 done in source — `sessions::data_sources`.** The scheduled title
  data-source types, sidecar load/save, source configuration, row conversion
  and poll path moved into `apps/freemixd/src/sessions/data_sources.rs` (565
  lines) behind `TitleDataSources`. The `title-data-sources.v1` sidecar format,
  HTTP fetch/cache behavior and authority `SetTitleRow` path are unchanged; the
  persistence test moved with the module. `sessions.rs` went from 7,026 to
  6,082 lines after both extractions.
- **Step 3 done in source — `native_media::plan`.** `native_media.rs` is now a
  facade (`mod plan; pub use plan::*;`) and the pure planning types, errors,
  `NativeProjectPlan` and route/scene/alias helpers moved into
  `crates/services/fm-daemon-native/src/native_media/plan/mod.rs` (1,888
  lines) plus `plan/audio.rs` (406 lines, `AudioPlanState` extracted in
  Step 4); `native_media.rs` shrank from 21,098 to 19,097 lines before the
  audio/GPU passes and to 8,054 lines after them. Public paths and test
  behavior are unchanged; the root now keeps only facade re-exports,
  `block_on`/`ThreadWaker` and tests.
- **Step 4 done in source — `native_media::audio` and `plan/audio.rs`.**
  Audio limits/errors, source/telemetry/decode/validation, mix plans,
  `NativeMasterRuntime` and clip-local Stinger lanes moved into
  `native_media/audio/{mod,master,mix,source,stinger}.rs` (4,970 lines total).
  `AudioPlanState` in `plan/audio.rs` owns the plan's audio fields and
  `NativeProjectPlan` keeps every public method as a thin delegate.
- **Step 5 done in source — `native_media::gpu`.** `NativeProjectGrades`,
  source rings/preflight/decode/playback, `NativeMediaRuntime` state and its
  construction/guide/frame-accounting methods, render/overlay/mix/FTB plans,
  Program readback and all source/GPU `impl NativeMediaRuntime` methods moved
  into `native_media/gpu/{mod,grades,runtime,source,render}.rs` (6,502 lines).
  Public paths are preserved through the `native_media` facade.
- **Step 6 done in source — one owner per mirror.** `PublishedAudioMeters`
  (`apps/freemixd/src/native_audio_meters.rs`) is the single shared slot for
  the newest published Master meters (AU-005). The session loop is its sole
  publisher; `NativeDaemon.latest_audio_meters` and its `finish_frame` write
  are gone, and both live multiview jobs (`Runtime::live_multiview_frame`)
  and the native display multiview pass read the same slot through
  `with_latest`. The `NativeDaemon.display_project` and
  `display_project_revision` mirrors are also gone:
  `multiview_output::display_multiview_requests` and `overlay_state` now read
  live input names and strip fallback meters from `ControlService::show()`'s
  `ShowState` (`prepare_job` does the same for live multiview jobs), and
  `sync_display_outputs` no longer takes or clones the project. New focused
  tests cover the shared published-meter slot
  (`published_meters_have_one_shared_slot`) and show-state fallback plus
  published live meters in display multiview overlays
  (`display_multiview_requests_read_show_and_published_meters`).
- **Project-switch failure/interruption coverage (done in source).**
  `project_switch.rs` now syncs marker bytes before publication, publishes via
  exclusive hard link (with checked-rename fallback), preserves unique staging
  files and consumes bad one-shot markers safely. `tests/project_switch.rs`
  has 10 integration tests covering missing/invalid targets, pre/post-
  publication interruption, corrupt autosaves, invalid marker paths/fields and
  restart-loop avoidance; `src/project_switch.rs` adds unit tests for marker
  reading/writing, staging exclusivity and target-pointer chains/conflicts.
- **Verified (2026-12-17, Daytona Debian 13 x86_64, Rust 1.97.0, base clone
  plus working tree):** `cargo fmt --all -- --check`, `cargo check --workspace
  --all-targets --all-features`, `cargo clippy --workspace --all-targets
  --all-features -- -D warnings`, `cargo test -p fm-daemon-native --lib
  --all-features` (138 passed, 2 ignored), `cargo test -p fm-daemon-native
  --test virtual_inputs` (5 passed), `cargo test -p freemixd --bin freemixd
  --features native-media -- --test-threads=1` (449 passed; non-native 252
  passed), `cargo test -p freemixd --test project_switch` (10 passed),
  `cargo test -p freemixd --test autosave_recovery` (5 passed), and the three
  `xtask` gates all pass. A parallel run of the native-media bin tests in the
  software-GPU sandbox intermittently hit SIGSEGV in native test processes
  (the same suite passed in parallel on an earlier run and passes serially);
  full native-media parallel validation still belongs on the named capable
  host.
- **Remaining:** native GPU/FFmpeg hardware-gated tests, full workspace soak
  runs, and the named-host baseline show. On this Daytona project the GPU
  sandbox endpoint answers `FEATURE_NOT_ENABLED` for the organization, macOS
  sandboxes require a paid reservation with no available model slots, and no
  Windows sandbox create operation is exposed; the Linux software-GPU sandbox
  still covers serial build/test verification.

## 0. Verified layout and path correction

The requested path
`crates/services/fm-daemon-native/src/sessions.rs` does not exist in the
current tree. The scheduler is still in the `freemixd` application:

- `apps/freemixd/src/sessions.rs` — 7,026 lines
- `apps/freemixd/src/sessions/io.rs` — 632 lines
- `apps/freemixd/src/tests/sessions.rs` — 3,803 lines (included from
  `apps/freemixd/src/tests.rs`; note that it also contains non-scheduler tests)
- `apps/freemixd/src/main.rs:252` declares `mod sessions;`

`fm-daemon-native` currently contains only:

- `crates/services/fm-daemon-native/src/lib.rs:16-17` (`native_media`,
  `native_sync`)
- `crates/services/fm-daemon-native/src/native_media.rs` — 21,098 lines
- `crates/services/fm-daemon-native/src/native_sync.rs` — 467 lines

`fm-daemon-render` is already split into five modules (see §2.5). The actual
scheduler file is `apps/freemixd/src/sessions.rs`; all scheduler line
references below are to that file unless named otherwise.

## 1. Constraints from the roadmap

- Split project operations and data polling out of `sessions.rs`.
- Keep scheduling, fairness and admission together in the session scheduler.
- Separate project planning, audio and GPU responsibilities inside
  `fm-daemon-native`.
- Extract modules before adding packages. All steps below add Rust modules
  inside existing crates; no `Cargo.toml` dependency or package changes.
- Avoid duplicating runtime state. See §4 for the ownership rules.
- Preserve existing public paths (`freemixd::native_media::*`,
  `fm_daemon_native::native_media::*`) and existing protocol/process tests.

## 2. Current responsibilities

### 2.1 `apps/freemixd/src/sessions.rs`

| Range | Responsibility |
|---|---|
| `1-17` | Module contract: one thread serves raw TCP peers and Web peers; native frames and group commits happen from the same loop. |
| `71-108` | Fairness/admission constants: `MAX_PEERS`, `MAX_REFUSING_PEERS`, `REFUSAL_DEADLINE`, `INBOUND_CAPACITY`, `OUTBOUND_CAPACITY`, `REPLY_RESERVE`, `LIVE_EVENTS_PER_PASS`, `MAX_BUNDLE_OPS_IN_FLIGHT`, `WRITE_BUDGET_PER_PASS`, `VIEW_STATUS_PERMISSION`. |
| `110-393` | Per-peer state and transport: `Phase`, `Accounting`, `Outbound`, `OutboundWrite`, `WebTransport`, `Transport`, `Peer` (`170-227`), `Counted`, `HeldResult`, `QueueRefusal`, `LossySlot` (`274-330`), `LossyRecords` (`341-393`). |
| `395-827` | `Peer` queue/lossy/thumbnail/shutdown helpers (`new`, `queue`, `reply`, `replace_*`, `offer_thumbnail`, `feed_thumbnail`, shutdown-preserving helpers). |
| `829-1939` | `run`: the single pass loop. It interleaves: stop checks; vMix poll; native deferred Preview collect; Web event accept; TCP accept; peer reads/heartbeats/timeouts; command turns/fairness; native group extraction and simulated group commit (`1130-1323`); bundle reply collection (`1350-1364`); worker result publication (`1336-1475`); playlist/cue clocks (`1494-1523`); title data polling (`1524-1535`); slideshow/media clocks/end triggers (`1536-1576`); frame pacer tick and display/network sync (`1577-1656`); autosave/simulated consumers/simulated audio/replay/reel/title-phase/monitor/thumbnail publication (`1657-1830`); live drain, writes, peer removal (`1838-1889`); native frame completion, statistics, deferred Preview, as-run (`1892-1937`). |
| `1941-1988` | `SimulatedPacer` (simulated frame loop for timed transitions). |
| `1990-2071` | `thumbnail_work`, `release_held_results` (lossy worker input and held-result fairness). |
| `2073-2082` | `recording_start_slot` (held `RecordStart` acknowledgement rule). |
| `2084-2158` | `read_peer`, `finish_after_read_close`, `dropping` (bounded reads, close reasons). |
| `2160-2239` | `command_turn`, `NATIVE_GROUP_COMMANDS`, `native_group` (command fairness and bounded group admission). |
| `2241-2294` | Web/raw principal helpers and peer counts (capacity admission). |
| `2296-2300` | `ProjectRecoveryFailure` — **project operations**. |
| `2302-2343` | `DispatchError`, `PreviewRequest`. |
| `2345-2703` | Title data sources (`url_path_extension`, `source_format`, `TitleRowSource`, `TitleRowSources` load/save/configure, `title_row_values`) — **data polling**. |
| `2705-2848` | Simulated scoreboard checkpoint/state and title-preview state wire helpers. |
| `2850-2918` | `Runtime<'a>`: borrowed control/store/workers plus `RefCell`/`Cell` runtime state. Project bundle state at `2912-2917`; title-source state at `2904-2905`. |
| `2920-3302` | `Runtime` project recovery/status/switch methods (`2924-2954` status helpers, `2960-3051` recovery operation, `3059-3302` switch staging) — **project operations**. |
| `3304-3373` | Read-only title preview/crawl/scoreboard state accessors. |
| `3375-3489` | `Runtime::poll_title_row_sources` — **data polling**. |
| `3491-3554` | Simulated clock tracking and playlist/cue catch-up. |
| `3556-3673` | `Runtime::dispatch_group` — group commit, session slot accounting, holding/releasing command slots, reply ordering. |
| `3675-4555` | `Runtime::dispatch` — the match over client messages. Project arms are at `3787-3819` (recovery), `3820-3903` (bundle), `3904-3945` (switch); data-source arm at `4152-4159`. |
| `4557-4639` | `refuse_request`, Web hidden-field command refusal, Web hidden helper, title template sync. |
| `4641-4719` | Frozen still PNG capture/asset write. |
| `4721-5083` | Exact title/scene/replay preview admission and dispatch; multiview definition/click and live frame requests. |
| `5085-5235` | Initial snapshot completion and cue-list states. |
| `5237-5416` | Over-capacity refusal and `handshake` (subscription, initial sync, recovery-status record appended at `5373-5379`, Web/monitor eligibility, session creation). |
| `5418-5517` | Monitor eligibility, retryable handshake, Web title-command predicate, Web live/resume resync record builders. |
| `5519-7026` | Unit tests for scheduler/lossy/write/command-turn mechanics plus one title-data-source test (`5533-5572`). |

`sessions/io.rs` owns per-pass I/O and should remain intact for this work:
`drain_live` (`29-87`), `WriteOutcome` (`89-93`), `write_web_peer`
(`106-198`), `write_peer` (`200-237`), `write_peer_pass` (`249-266`),
`finish_outbound` (`268-286`), `write_lossy` (`288-308`), status publishers
(`310-525`), lossy discard (`530-535`), `ShutdownQueue`/`shutdown_peers`/
`close_all`/`shutdown_for_reason`/`close_peer` (`537-632`), and the replay/reel
status pacers (`391-473`).

Adjacent modules already holding parts of these flows:

- `apps/freemixd/src/project_switch.rs`: `SwitchPlan` (`29-36`),
  `TargetPointer` (`38-48`), `target_identity` (`50-58`), `write_marker`
  (`66-99`), `remove_marker` (`101-108`), `inspect_target_pointer`
  (`120-149`), `read_marker` (`162-221`), `restore_in_place` (`223-251`),
  `resolve_startup_path` (`253-280`), `finish_shutdown` (`282-291`).
- `apps/freemixd/src/bundle_ops.rs`: background bundle worker
  `execute`/`execute_operation` (`210-256+`) and typed failure mapping.
- `apps/freemixd/src/recovery.rs`: `StartupRecovery` (`14-23`),
  `load_and_recover_with_status` (`30-68`), `recover_from_manifest`
  (`107-161`), `replay_journal` (`211-290`).
- `apps/freemixd/src/autosave.rs`: `DaemonAutosave` (`29-121`).
- `apps/freemixd/src/command_window.rs`: `execute_command_group` (`68`),
  `execute_session_command` (`320`), `execute_authority_command` (`411`),
  `execute_native_authority_command` (`506`), `stored_project_checkpoint`
  (`1880`).
- `apps/freemixd/src/title_row_cursor.rs`: `TitleRowCursors` (`69`); already
  separate from sessions.
- `apps/freemixd/src/multiviews.rs`: `Multiviews` (`29`); already separate.
- `apps/freemixd/src/client.rs` (`337-620`) and
  `apps/freemixd/src/transport.rs` (`181-536`) hold handshake/session
  admission and wire helpers used by `sessions.rs`.

### 2.2 `apps/freemixd/src/native_daemon.rs` and realizers

`NativeDaemon` is the composition root of live native state (fields at
`native_daemon.rs:19-292`):

- `project_plan: NativeProjectPlan` (`58`) is the single live mutable plan.
  It is compiled in `start_with_optional_context` (`371-380`), updated for live
  edits in `begin_frame` (`3123-3310`, including audio strip/mixer updates at
  `3185-3238` and scene refresh at `3143-3145`), and cloned into
  `AudioRenderJob`/`VideoRenderJob` at `3245` and `3273`.
- `audio: NativeAudioHandle` (`57`) and `video: NativeVideoHandle` (`63`) own
  the realizer threads; `latest_frames` (`65`) is a read-only shared handle;
  `runtime: Arc<NativeMediaRuntime>` (`83`) is shared by monitor/display code.
- `grade_cache: grading::GradeCache` (`61`) feeds
  `compiled_grades` (`3088-3096`); the video realizer itself caches prepared
  grades in `PreparedGrades` (`native_video_realizer.rs:673-697`).
- `display_project`/`display_project_revision` (`45-46`),
  `display_multiviews` (`47`), `latest_audio_meters` (`49`) and
  `latest_multiview_textures` (`53`) are non-authoritative caches for display
  multiview rendering (`sync_display_outputs` at `742`).

`native_audio_realizer.rs` owns `NativeAudioHandle`/`AudioRenderJob` and moves
the `NativeMasterRuntime` on its own thread. `native_video_realizer.rs` owns
`VideoRealizer` (`699-715`) with `NativeSourcePlayback` registries, slides,
replay, monitor tap, cached prepared grades and feed textures.

### 2.3 `crates/services/fm-daemon-native/src/native_media.rs` section map

`crates/services/fm-daemon-native/src/native_media.rs` currently mixes four
large concerns in one file:

| Range | Responsibility |
|---|---|
| `1-5` | Crate module docs: local-file decode and native GPU composition root. |
| `85-94` | Shared constants (`RGBA16_FLOAT_BYTES_PER_PIXEL`, in-flight slots, source/audio refill watermarks, `MAX_NATIVE_AUDIO_STRIPS`, gain ramp, `MAX_MIX_AUDIO_HISTORY`, `MAX_PUSHED_AUDIO_FRAMES`). |
| `96-2464` | Pure project planning: limits/routes/scene/alias/stinger types, `NativeProjectPlanError` (`554-661`), `NativeProjectPlan` (`663-732`), `NativeProjectGrades` (`734-809`), `impl NativeProjectPlan` (`811-1922`), logical-output render helper types (`1923-2140`), output frame request/outcome types (`2142-2194`), peak/execution helpers (`2195-2263`), alias/scene/audio route helpers (`2265-2463`). |
| `2465-2488` | Generic synchronous `block_on`/`ThreadWaker` used by blocking wrappers and tests. |
| `2490-3679` | Video source preflight/playback: `NativeMediaPreroll`, `NativeMediaError`, `NativeSourceLimits`/`NativeResolvedSource`/errors, `NativeSourceRegistry`, `NativeVideoPrefix`, `NativeDecodeWorker`, `NativeLatestFrames`, `CapturedStill`, `NativeSourcePlayback`. |
| `3680-4434` | Audio types/state/workers: `NativeAudioLimits`, `NativeMasterError`, pushed/decoded `NativeAudioSource`, charge/reservation/telemetry/scratch/meter types, audio decode worker, stinger audio trigger/request/playback/runtime types. |
| `4435-6865` | Audio runtime: `NativeMasterPluginStage`, `NativeMasterRuntime` state (`4452-4494`), its full preflight/plan/mix/catalogue/refill/render implementation (`4497-6865`). |
| `6866-7103` | Clip-local stinger audio implementation (`NativeStingerAudioRuntime`, `NativeStingerAudioPlayback`) and `stinger_insert`. |
| `7104-8123` | Pure audio validation, cadence/timing math, mixing plans/helpers (`NativeAudioMixPlan`, legacy bus gains, strip/plan translation, `native_audio_mix_plan`, stinger request/planning, FTB audio). |
| `8124-8240` | Video mix/FTB plan compilation (`NativeMixPlan`, `NativeStingerMixPlan`, `NativeProjectMixPlan`, `compositor_transition_kind`, `native_mix_plan`, `native_project_mix_plan`, `native_fade_to_black_plan`). |
| `8241-8768` | Source timing/validation/registry helpers and slide layer (`NativeSlideLayer`, `slide_crop`). |
| `8769-12844` | GPU runtime and rendering: `NativeMediaRuntime` (`8769-8783`), guide/frame/readback state (`8785-8837`), construction/guides (`8838-9056`), grade upload (`9057-9321`), frame-slot accounting (`9322-9416`), source preflight/playback/ingestion/slides (`9418-10646`), project/frame/output/multiview/overlay rendering (`10647-12590`), transitions/readback/present/still capture/diagnostics (`12591-12844`). |
| `12845-20567` | One unit-test module covering plan, audio, source and GPU. |
| `20569-20823` | `latest_frame_tests`. |
| `20825-20984` | Production audio mapping helpers (`map_pushed_audio`, `pushed_audio_gains`, `standard_audio_layout`, `standard_audio_gains`) sitting between test modules. |
| `20986-21098` | `pushed_audio_mapping_tests`. |

Key planning/audio coupling inside `NativeProjectPlan`: the plan struct stores
audio plan fields (`native_media.rs:665-696`) and exposes audio accessors and
mutators (`1323-1608`, plus `input_count` at `1885`), while its `compile` fills
them at `1158-1175` and `1202-1240`.

### 2.4 `fm-daemon-native/src/native_sync.rs`

Already cohesive and separate: wire sample conversion (`45-102`),
`SourceSyncTracker` (`104-142`), `SyncLog` (`144-174`), record formatting
(`176-197`), tests (`200-467`). No Step 5 split needed.

### 2.5 `fm-daemon-render`

| File / range | Responsibility |
|---|---|
| `lib.rs:16-20` | Public modules: `grading`, `monitor_tap`, `scene_render`, `stills`, `title_render`. |
| `grading.rs:25-42` | `load_grade_luts` (bundle LUTs, bypass logging). |
| `grading.rs:44-72` | `GradeCache::at` (compiled grades cached per engine revision, shared by `Arc::ptr_eq`). |
| `monitor_tap.rs:85-176` | Wire fit/encode helpers (`fit_within`, `fit_monitor`, `encode_group`, `MonitorPicture`, `encode_picture`). |
| `monitor_tap.rs:178-327` | `RealizedOverlay`, `RealizedMonitorState` (state copied from `ControlService`). |
| `monitor_tap.rs:413-1185` | `SimulatedMonitorTap`: CPU simulated composition, title replay, stills, Program overlays, caches. |
| `monitor_tap.rs:1248-1511` | `MonitorProject`, `WorkerSlot`, `WorkerShared`, `SimulatedMonitorWorker` (off-loop latest-wins worker thread). |
| `monitor_tap.rs:1532-3185` | Unit tests. |
| `scene_render.rs:55-295` | Pure CPU-reference scene composition API (`SceneSources`, `scene_of_input`, `render_scene`, `render_scene_model`, `grade_premultiplied`, `simulated_pipeline`). |
| `scene_render.rs:298-905` | Private `Composer`/`MonitorGrid` geometry and helpers. |
| `stills.rs:43-158` | `FOLDER_POLL`, still timing/decode/path resolution, `list_folder`. |
| `stills.rs:160-233` | `SlideshowFolders` (polled on session loop), `SlidesShown`. |
| `stills.rs:246-472` | `StillPictures` cache and `compose_slides`. |
| `stills.rs:489-655` | Unit tests. |
| `title_render.rs:1-19` | Re-export facade over `fm-title-render` (`TitleAssets`, render helpers). |

These modules are already small and cohesive. Their state is owned by their
consumers (`sessions::Runtime` owns `grade_cache`, `slideshow_folders`,
`thumbnail_grades`; `SimulatedMonitorWorker` owns its own caches). Leave them
in place during the Step 5 extraction so the refactor does not move authority
across crate boundaries; optional follow-up is in §6.

## 3. Proposed module boundaries and exact moves

### 3.1 Session scheduler: `apps/freemixd/src/sessions/`

Keep `sessions.rs` as the scheduler module and add child modules.

#### A. New `apps/freemixd/src/sessions/project_ops.rs`

Project-domain execution and state only; it must not handle peers, sessions,
queues, replies or loop scheduling (those remain in `sessions.rs`).

Move:

- `ProjectRecoveryFailure` (`sessions.rs:2296-2300`).
- `Runtime::project_recovery_status` (`2924-2928`).
- `Runtime::project_recovery_status_result` (`2932-2937`).
- `Runtime::recovery_status_with` (`2939-2954`).
- `Runtime::project_recovery_response` (`2960-3051`).
- `Runtime::project_switch_response` (`3059-3302`).
- New `pub(super) struct ProjectOperations` owning only:
  - `bundle_reply_sender: mpsc::Sender<(u64, WireMessage)>` (was `Runtime::bundle_reply_sender`, `2912-2913`)
  - `bundle_replies: RefCell<mpsc::Receiver<(u64, WireMessage)>>` (was `2914-2915`)
  - `bundle_in_flight: Cell<usize>` (was `2916-2917`)
- New methods on `ProjectOperations`:
  - `new()` creates the channel and owns both ends (replaces `run` setup at
    `890-891` and `Runtime` init at `927-929`).
  - `begin_bundle_request(...)`: current validation/worker-spawn/error
    construction from dispatch arm `3820-3903`, with `MAX_BUNDLE_OPS_IN_FLIGHT`
    kept as the operation-capacity bound. The dispatch arm still performs
    `Session::admit_project_bundle` and all peer reply/error enqueueing.
  - `poll_bundle_replies(...)`: drains completed bundle replies and decrements
    `bundle_in_flight`, returning `(peer_id, WireMessage)` pairs to the loop
    (replaces `run` lines `1350-1364`). Peer lookup/reply stays in the loop.
  - `remove_switch_marker()` wrapper around existing
    `crate::project_switch::remove_marker` only for the reply-failure undo
    currently at dispatch `3920`; `process_shutdown.request_project_switch()`
    stays in the dispatch arm.
- Add a borrowed context/parameter list for `store`, `control`, `authority`,
  `bundle_root`, `autosave_interval_seconds`, and `startup_recovery`; do not
  copy those fields into `ProjectOperations`.
- Replace `Runtime`'s three bundle fields with one
  `project_ops: ProjectOperations` field. Keep call-site changes minimal:
  - handshake status append (`5373-5379`) calls the recovery status helper
    with the runtime context;
  - dispatch arms `3787-3819`, `3820-3903`, `3904-3945` keep admission,
    current revision capture, reply/error construction, and `DispatchError`
    mapping in `sessions.rs`, delegating only operation execution/staging;
  - loop calls `runtime.project_ops.poll_bundle_replies(...)`.

Do not move: `DispatchError`, `Peer`, `Session` admission,
`admit_project_recovery/bundle/switch`, `MAX_BUNDLE_OPS_IN_FLIGHT` peer
fairness, `run` loop ordering, shutdown handling, or `process_shutdown`.

#### B. New `apps/freemixd/src/sessions/data_sources.rs`

Title data polling implementation and state only; the poll call stays at its
existing point in the scheduler loop order.

Move:

- `url_path_extension` (`2345-2352`).
- `source_format` (`2354-2365`).
- `TitleRowSource` (`2367-2381`).
- `TitleRowSources` (`2383-2680`), including
  `TITLE_ROW_SOURCES_FILE`, `TITLE_ROW_SOURCES_VERSION`,
  `MAX_TITLE_ROW_SOURCES` (`2389-2394`) and its `load`, `save`, `configure`
  methods.
- `title_row_values` (`2682-2703`).
- `Runtime::poll_title_row_sources` (`3375-3489`) as a method on a new
  `pub(super) struct TitleDataSources` (or on `TitleRowSources` with explicit
  control/store/authority/native/process-shutdown parameters). It retains the
  existing `execute_authority_command` single-writer path and current
  `SetTitleRow` command construction (`3448-3482`).
- New `pub(super) struct TitleDataSources` owns
  `RefCell<TitleRowSources>`; replace `Runtime::title_row_sources`
  (`2904-2905`) with one `data_sources: TitleDataSources` field and replace
  the initializer at `921` with `TitleDataSources::load(as_run_root)`.
- Move the unit test `title_row_sources_persist_and_resume`
  (`sessions.rs:5533-5572`) alongside the new module (updating its
  `TitleRowSource`/`TitleRowSources` imports).
- Dispatch arm `4152-4159` calls `runtime.data_sources.configure(...)`; loop
  call `1524-1535` calls `runtime.data_sources.poll(...)`.

Keep in `sessions.rs`: `TitleRowCursorRequest` handling (`4160-4239`) and
`title_row_cursor` module integration (it is already separate in
`apps/freemixd/src/title_row_cursor.rs`), all clocks/pacers, slideshow folder
polling, monitor/thumbnail/replay/reel/status workers, and scheduling/fairness.
Do not move clocks into `data_sources.rs`: `playlist_clock`, `cue_clock`,
`media_clock`, `end_triggers`, `slideshow_folders`, and `SimulatedPacer` are
show-timing/fairness controls and must stay in the scheduler pass.

#### C. Files that stay as-is

- `apps/freemixd/src/sessions/io.rs` unchanged.
- `sessions.rs` keeps all peer/transport/queue types, constants, `run`, frame
  pacing, command turn/group admission, `dispatch_group`, `dispatch` routing
  and non-project/non-data arms, handshake, snapshots, preview/multiview
  handling, Web filtering, and tests other than the title-source test.
- New module files should use `crate::...` imports rather than the `super::...`
  root-glob imports in `sessions.rs`; this is required because a child of
  `sessions` no longer has the crate-root wildcard in `super`.

### 3.2 `fm-daemon-native`: keep one public facade, add child modules

Keep `crates/services/fm-daemon-native/src/native_media.rs` as the module root
and make it a facade that preserves all existing public paths:

```rust
mod plan;
mod audio;
mod gpu;

pub use plan::*;
pub use audio::*;
pub use gpu::*;
```

(plus the existing `pub(crate)`/`pub(super)` shared `block_on`/`ThreadWaker`
stays at the root, or moves to a shared `exec` submodule re-exported
privately). Put new files under `crates/services/fm-daemon-native/src/native_media/`
so `native_media.rs` remains the module root and external imports such as
`freemixd::native_media::{NativeMasterRuntime, NativeProjectPlan, ...}` and
`crates/services/fm-daemon-native/tests/virtual_inputs.rs:6` need no path
changes. All code stays under the crate's existing lints.

#### A. Project planning: `native_media/plan/mod.rs` (+ `native_media/plan/audio.rs`)

Move into `plan/mod.rs`:

- Planning-only constants and bounds: `RGBA16_FLOAT_BYTES_PER_PIXEL` usage
  shared with source validation can stay root `pub(super)` or move with one
  copy; `NativeProjectLimits` (`96-118`).
- Route/scene/alias types and helpers:
  `NativeVideoRoute` (`120-126`), `NativeFeedFrames` (`128-142`),
  `NativeAudioRoute` (`144-148`), `NativeSceneSource` (`150-167`),
  `NativeAliasSource` (`169-174`), `NativeAliasCrop` (`176-184`),
  `NativeAliasLayer` (`186-191`), `NativeScenePlan` (`193-222`), test-only
  `SCENE_REFRESH_REBUILDS` (`224-232`), `scene_with_alias_layers`
  (`234-261`), `resolved_scene` (`263-276`), `native_scene_composition`
  (`278-365`), `with_native_layer_key` (`367-438`), `NativeSceneGrades`
  (`440-463`), `impl NativeScenePlan` (`465-530`), `NativeSceneExecution`
  (`532-537`).
- Stinger plan data: `NativeStingerConfig` (`539-545`),
  `NativeStingerFrameRequest` (`547-552`).
- `NativeProjectPlanError` (`554-661`).
- `NativeProjectPlan` (`663-732`) and `impl NativeProjectPlan` (`811-1922`)
  except audio-specific methods listed below.
- Planning helpers: `maximum_native_execution_peak` (`2195-2225`),
  `scene_execution_for_routes` (`2227-2263`), `native_execution_peak`
  (`2265-2282`), `ResolvedAlias`/`resolve_alias_target`
  (`2284-2337`), `synthetic_black_scene_id` (`2339-2353`),
  `resolve_scene_source` (`2355-2394`), `visit_native_scene` (`2396-2433`),
  `resolve_audio_route` (`2435-2463`).
- Leave `NativeProjectGrades` (`734-809`) with the GPU grade-upload owner
  `gpu/grades.rs`, while `NativeProjectPlan.grades` remains one field of the
  plan; `NativeProjectPlan::grades`/`set_grades` (`1256-1270`) stay as the
  plan-level API.
- Audio-plan separation: introduce `plan/audio.rs` with an owned
  `AudioPlanState` for the audio fields currently at lines `665-696`
  (`audio_routes`, `audio_strips`, `audio_groups`, `audio_group_levels`,
  `audio_group_solos`, `audio_group_parents`, `audio_solo_mode`,
  `audio_bus_gains`, `output_audio_gains`, `aux_bus_levels`,
  `output_aux_buses`, `output_mix_minus`, `aux_bus_dsp`, `audio_dsp`,
  `master_audio_dsp`), move the audio compile block (`1158-1175`,
  `1202-1240`), audio accessors/mutators (`1323-1608`) and `input_count`
  (`1885-1888`) there, and keep `NativeProjectPlan` public methods as thin
  delegates so `native_daemon.rs` (`3185-3238`, etc.) and existing tests do not
  change call sites. `stingers` stays plan data shared by audio and GPU; expose
  read accessors instead of direct field access from siblings.
- Keep `ThreadWaker`/`block_on` (`2465-2488`) in the root `native_media.rs` as
  `pub(super)` shared helper (or `native_media/exec.rs` re-exported privately)
  so every new module and tests use one copy.

#### B. Audio: `native_media/audio/{mod,master,mix,stinger,source}.rs`

Move all audio production code and audio-only helpers into the audio module
tree; no GPU types or worker ownership cross into it.

- `audio/mod.rs`:
  - `NativeAudioLimits` (`3680-3706`),
    `partition_native_audio_limits`/`partition_stinger_audio_limits`
    (`3708-3753`), `native_source_has_audio` (`3755-3775`),
    `NativeMasterError` (`3777-3957`) and its `Display`/`Error`/`From` impls.
  - re-exports of the audio runtime types to keep
    `native_media::NativeMasterRuntime`, `NativeAudioMeters`,
    `NativeAudioTelemetry`, `NativeStingerAudioRuntime` paths stable.
- `audio/source.rs`:
  - `PushedAudio`/`MAX_PUSHED_AUDIO_FRAMES` (`3959-3967`),
    `NativeAudioSource` (`3969-4036`), `NativeAudioCharge` (`4038-4043`),
    `NativeAudioReservation` (`4045-4051`), `NativeAudioTelemetry`
    (`4053-4115`), `NativeAudioScratch` (`4117-4167`, impl `4214-4267`),
    `NativeAudioMeters` (`4169-4198`), `StagedAudioPadding` (`4200-4205`),
    `ValidatedCompletedAudioPage` (`4207-4212`), `NativeAudioDecodeRequest`/
    `Result`/`Worker` (`4288-4398`), `ValidatedAudioPage` (`4400-4405`).
  - Page/cadence/timing validation and helpers (`7104-7678`: audio limits
    validation, window/page/block validation, timestamp/sample conversions,
    cadence helpers, absolute frame spans).
  - Production pushed-audio helpers actually located after tests:
    `map_pushed_audio`, `pushed_audio_gains`, `standard_audio_layout`,
    `standard_audio_gains` (`20825-20984`). Move them to production code, not
    behind `#[cfg(test)]`; move `pushed_audio_mapping_tests`
    (`20986-21098`) with them.
- `audio/mix.rs`:
  - `NativeAudioMixPlan` (`7679-7687`), `legacy_audio_bus_gains`
    (`7689-7731`), `legacy_project_output_planes` (`7733-7749`),
    `mix_project_audio_strips` (`7751-7835`), `planar_audio_submission`
    (`7837-7869`), `logical_source_gain` (`7871-7880`), `native_input_state`
    (`7882-7893`), `native_gain` (`7895-7908`), `native_mixer_group`
    (`7910-7913`), `native_solo_mode` (`7915-7922`), `native_aux_bus`
    (`7924-7930`), `apply_strip_sends` (`7932-7943`), `native_bus_send`
    (`7945-7954`), `native_group_state` (`7956-7962`),
    `native_audio_input_state` (`7964-7975`), `native_input_delay`
    (`7977-7985`), `native_audio_mix_plan` (`7987-8011`),
    `native_project_audio_mix_plan` (`8013-8042`),
    `sample_linear_audio_mix_plan` (`8084-8104`),
    `apply_fade_to_black_audio` (`8106-8122`).
  - Move `stinger_insert` (`7071-7103`) with stinger mixing or here.
- `audio/stinger.rs`:
  - `NativeStingerAudioTrigger`/`Request`/`Playback`/`Runtime` (`4407-4433`),
    impls (`6866-7070`), and `stinger_audio_request` (`8044-8083`).
  - This module needs narrow `pub(super)` accessors/helpers on
    `NativeMasterRuntime` for the fields currently touched directly
    (`cadence_origin_frame`, `expected_next_frame`, mixer clones) rather than
    making all master fields visible.
- `audio/master.rs`:
  - `NativeMasterPluginStage` (`4435-4450`), `NativeMasterRuntime`
    (`4452-4494`), `MAX_MIX_AUDIO_HISTORY` (`4495`), `impl NativeMasterRuntime`
    (`4497-6865`) with all its methods: preflight (`4506`, `4528`, `4911`),
    stinger replacement/catalogue/pushed audio (`4955-5225`), meters and
    plugin/mixer updates (`5201-5770`), service/refill/accounting
    (`5794-6295`), render/mix (`6304-6865`).
  - No duplicated mixer/source state: `NativeMasterRuntime` remains the sole
    owner of `mixer`, `pending_mixer`, `sink`, `sources`, decode worker,
    scratch, telemetry and `stinger_audio`.

#### C. GPU/source: `native_media/gpu/{mod,runtime,grades,render,source}.rs`

Recommended layout keeps `NativeMediaRuntime` state defined once in
`gpu/mod.rs` and its methods in child modules (children can access the parent
struct's private fields without widening to `pub`):

- `gpu/mod.rs`: declare `NativeMediaRuntime` (`8769-8783`) and re-export
  child types (`NativeMediaError`, `NativeSourceRenderError`,
  `NativeMediaPreroll`, `NativeProgramReadback`, etc.) so the root facade
  re-exports the same public names.
- `gpu/runtime.rs`:
  - state types: `GuideOverlayCache` (`8785-8792`),
    `NativeProjectFrameTelemetry` (`8794-8800`), `NativeProjectFrameState`
    (`8802-8804`), `NativeProjectRenderGuard` (`8806-8817`);
  - `impl NativeMediaRuntime` construction/context/guides/frame accounting:
    `new_blocking`/`new`/`from_context_blocking`/`from_context` (`8845-8908`),
    `context`/`set_safe_area_guides`/`route_safe_area_guides*`/
    `guide_overlay_texture` (`8910-9056`), `project_frame_telemetry`/
    `acquire_project_render`/`complete_in_flight_project_frame`/
    `begin_project_frame`/`finish_project_frame`/
    `complete_project_frame_blocking` (`9322-9416`);
  - `NativeProgramReadback` (`8819-8836`) with readback/present/still/diagnostic
    methods from `12591-12844` (or a sibling `gpu/readback.rs` if that file
    grows beyond the 5k-line target).
- `gpu/grades.rs`:
  - `NativeProjectGrades` (`734-809`) and its `PartialEq`/`Eq` impls;
  - `prepare_project_grades`, `prepare_project_grades_blocking` (`9057-9100`);
  - grade application helpers `grade_project_leaves` (`9101-9153`),
    `render_alias_leaf_crops` (`9154-9204`), `render_alias_scene_crops`
    (`9205-9242`), `grade_feed_inputs` (`9243-9290`),
    `grade_scene_inputs` (`9291-9320`).
  - `NativeMediaRuntime::grade_renderer` stays owned on the runtime; the
    prepared values remain attached once to the plan via `set_grades`.
- `gpu/render.rs`:
  - render plan/overlay helper types and functions: `LogicalBase`,
    `NativeOverlaySource`, `NativeProgramOverlay`, `plan_overlay`,
    `is_program_background`, `logical_output_fade_to_black`, `settled_input`,
    `feed_input`, `mix_feed_layer`, `LogicalCellFeed`,
    `LogicalCellTexture`, `MultiviewCellTexture`,
    `collect_display_multiview_inputs`, `collect_multiview_mix_inputs`,
    `overlay_motion_kind` (`1923-2140`);
  - output types `NativeOutputFrame`, `NativeDisplayMultiviewRequest`,
    `NativeProjectRenderOutcome` (`2142-2194`);
  - video mix/FTB plan helpers `NativeMixPlan`, `NativeStingerMixPlan`,
    `NativeProjectMixPlan`, `compositor_transition_kind`, `native_mix_plan`,
    `native_project_mix_plan`, `native_fade_to_black_plan` (`8124-8240`);
  - `NativeSourceRenderError` (`2953-3115`) and render methods
    `render_frame_result` (`10647-10671`),
    `render_project_scenes` (`10673-10833`), all
    `render_project_frame_result*`/`render_project_outputs*` entry points and
    private output/multiview/overlay/base mix helpers (`10834-12590`), plus all
    `*_blocking` render wrappers (`12367-12498`, `copy_feed_texture*`),
    `crop_project_texture`/`copy_feed_texture` (`12501-12590`).
- `gpu/source.rs` (or a root `source.rs` if preferred; keep one module for the
  GPU-resident source ring):
  - `NativeMediaPreroll` (`2490-2515`);
  - `NativeSourceLimits`/`NativeResolvedSource` (`2626-2680`),
    `NativeSourceError`/`NativeSourcePreflightError`/
    `NativeSourcePlaybackError` (`2682-2951`), `NativeVideoSourceKind`/
    `NativeVideoPrefix`/`NativeSourceRegistry` (`3117-3354`),
    `NativeDecodeOperation`/`Request`/`Result`/`Worker` (`3355-3444`),
    `NativeLatestFrames` (`3446-3485`), `CapturedStill` (`3487-3491`),
    `NativeSourcePlayback` (`3493-3679`);
  - source timing/validation/registry helpers and `NativeSlideLayer`/
    `slide_crop` (`8241-8768`);
  - `impl NativeMediaRuntime` source methods: `preroll_local_blocking`
    (`9418-9453`), preflight entry points (`9455-9794`),
    `service_source_playback*` (`9795-9854`), ingest (`9855-9993`),
    upload still / present slides / insert live source
    (`9994-10216`), service inner/refill loops (`10217-10646`), plus raw
    `blocking` wrappers at `10611-10646` and source-validation calls.
  - Keep source ownership in `VideoRealizer` (`native_video_realizer.rs:699-715`);
    these are methods that borrow `&mut NativeSourcePlayback`, not a second
    playback owner.

Tests split (do not leave mixed test module blind to moved private items):

- `native_media/tests/` or each module's `#[cfg(test)] mod tests`:
  - plan tests: e.g. `native_project_plan_*`, scene refresh/grade/feed/alias
    plan tests (roughly `13657-16170`, excluding pure audio and GPU-only
    tests);
  - audio tests: refill (`13508-13541`), audio timing/pages/pushed/
    synchronizer/reservation/eos/mix/meter/group/aux/stinger/fade tests
    (`17023-19557`), logical-output audio/bus/main-program tests
    (`20170-20462`), pushed mapping (`20986-21098`);
  - source tests: `16197-16438`, `16754-17022`, `latest_frame_tests`
    (`20569-20823`);
  - GPU tests: `19560-20169`, `20463-20568` (plus cross-boundary render/plan
    integration tests `13684-14588`, `19111-19272` kept in a shared
    `tests/integration.rs` child so both module APIs are exercised).
  - Move shared test helpers (`input`, `scene`, `output`, `add_leaf`,
    `layer`, `frame_result*`, `native_test_runtime`, RGBA16 helpers) into
    `native_media/tests/support.rs` or duplicate-free module-scoped helpers.
    `audio_test_master`/`silent_test_master` construct `NativeMasterRuntime`
    literals at `13574`/`13626`; give audio tests a test-only constructor or
    move them with `audio/master.rs` so fields stay private.

### 3.3 `fm-daemon-native` state ownership summary

| State | Single owner | Access pattern after split |
|---|---|---|
| Authoritative engine/show state | `ControlService` in `SharedControl` | Passed by reference to sessions, project ops, data polling, native daemon; never cloned as authoritative state. |
| Durable project | `StoredProject` in run loop / project stores | Mutated only by command/journal/checkpoint paths; project ops and data sources use existing store/command helpers. |
| Live `NativeProjectPlan` | `NativeDaemon.project_plan` (`native_daemon.rs:58`) | Mutated only in `begin_frame`; cloned into per-frame audio/video jobs; planning/audio/GPU modules only read `&NativeProjectPlan` and helpers. |
| Prepared grades (`NativeProjectGrades`) | Video realizer `PreparedGrades` (`native_video_realizer.rs:673-697`) + per-consumer `GradeCache`s | `set_grades` attaches one prepared value to plan; do not add a second grade cache in plan/audio/GPU modules. |
| Audio mixer/decode/stinger state | `NativeMasterRuntime` (owned by audio realizer thread) | `NativeStingerAudioRuntime` nested inside `NativeMasterRuntime`; methods borrow `&mut self`; never mirrored in GPU/source. |
| GPU context/pipelines/frame guard/guide cache | `NativeMediaRuntime` (`Arc` shared by daemon/monitor/display) | Methods in `gpu/*` take `&self`/`&mut self`; no second runtime/context. |
| Video playback/source rings/publication | `NativeSourcePlayback` owned by `VideoRealizer` (`native_video_realizer.rs:699-715`) | `NativeLatestFrames` handle shared read-only with `NativeDaemon.latest_frames`; source methods borrow playback. |
| Project bundle replies/in-flight count | `ProjectOperations` field of sessions `Runtime` | One channel + `Cell<usize>`; only `ProjectOperations` decrements/increments; loop only drains and replies. |
| Scheduled title data sources | `TitleDataSources` field of sessions `Runtime` | Owns `TitleRowSources`; engine title values remain in `ControlService`; poll applies authority commands only. |
| Session state/admission/fairness | `sessions.rs` (`Peer`, `Session`, queues, budgets, pacers) | Stays in scheduler; extracted project/data modules never touch peers or scheduling. |
| Published Master meters | `PublishedAudioMeters` (`apps/freemixd/src/native_audio_meters.rs`), shared by the session runtime and native handle | Session loop publishes once; live and display multiview readers borrow through `with_latest`; no second copy. `NativeDaemon.pending_audio_meters` is only the per-frame outbox to the session loop. |
| Display multiview project view | `ControlService::show()` borrowed `ShowState` | `display_multiview_requests`, `overlay_state` and `prepare_job` read live input names and strip fallback meters; no `DisplayProject` clone or revision mirror. |
| Monitor/slideshow/grading caches | Their consumer (`SimulatedMonitorWorker`, `sessions::Runtime`, `thumbnail_grades`, etc.) | Keep per consumer; do not hoist into a shared mutable cache. |

## 4. Ownership and visibility rules for the extraction

1. **Do not duplicate state to avoid cross-module borrows.** Move fields into
   the new owning struct; replace old fields rather than keeping aliases:
   `Runtime.{bundle_*, title_row_sources}` → `Runtime.{project_ops,
   data_sources}`; `NativeProjectPlan` audio fields → owned
   `AudioPlanState` inside the one plan instance; `NativeMediaRuntime` state
   stays in one struct with impl blocks in child modules.
2. **One type definition, one impl owner per concern.** Rust allows inherent
   `impl` blocks in child modules. Define `NativeMediaRuntime` and
   `NativeProjectPlan` in their module roots, move method groups to child
   modules, and let children use private parent fields. For sibling access
   (e.g. audio runtime reading plan audio routes, stinger reading master
   fields, GPU/source reading plan scenes), add small `pub(super)` read
   accessors/methods or a `pub(super)` field only where necessary; never widen
   fields to `pub` or make a second copy.
3. **Preserve the public facade.** `native_media.rs` keeps `pub use` of all
   currently public items. External callers in `apps/freemixd/src` and
   integration tests must compile without import rewrites. Internal helpers
   use `pub(super)`/`pub(crate)` only.
4. **Respect the existing authority boundaries.**
   - Project operations stage/read/write through `ProjectStore`,
     `DurableStore`, `project_switch`, and `bundle_ops`; only the existing
     command/journal path mutates the project.
   - Data polling applies rows only through `execute_authority_command`; it
     does not mutate `StoredProject` or the engine directly.
   - Native planning is pure model → plan compilation/update; audio owns
     mixer/decode/stinger state; GPU owns context/compositor/readback; source
     owns decode rings but is invoked by GPU runtime methods and owned by the
     video realizer.
   - No module may spawn a second copy of an existing worker: project bundle
     worker remains bounded/owned by `ProjectOperations`, audio decode worker
     by `NativeMasterRuntime`, video decode worker by `NativeSourcePlayback`,
     monitor worker by `fm-daemon-render::monitor_tap`, frame realizers by
     `NativeDaemon`.
5. **Do not expand `fm-daemon-render` state during this work.**
   `GradeCache`, `SlideshowFolders`, `StillPictures`, `SimulatedMonitorTap`
   caches and `SimulatedMonitorWorker` caches stay with their current owners.
   `native_media` should not absorb CPU-reference/monitor rendering; the two
   crates keep their existing boundary (GPU vs shared CPU/simulated preview).
6. **Feature/cfg parity.** Keep `#[cfg(test)]` helpers/methods and
   `#[cfg(feature = "native-media")]` boundaries on the same types after
   moving; do not accidentally move test-only fields into production builds
   or leave production functions (`map_pushed_audio`, etc.) in a test module.

## 5. Compile and test risk

- **No dependency graph change:** no new package/crate edges, so
  `xtask deps check` should not change; verify anyway.
- **Rust module privacy is the main failure mode.**
  `native_media` tests and GPU/audio plan code directly access private fields:
  `NativeProjectPlan` (`scenes`, `audio_routes`, `audio_strips`, `stingers`,
  `grades`, `dimensions`), `NativeMediaRuntime` (`context`, `normalizer`,
  `composition_renderer`, etc.), `NativeMasterRuntime` (`mixer`,
  `pending_mixer`, `collect_output`, etc.), `NativeSourcePlayback`
  (`registry`, `worker`, `latest`, `failed`, `orphaned`). Plan visibility
  (`pub(super)`/accessors) in the same change as each move; do not discover
  100 privacy errors after moving all sections at once.
- **Child-module imports in `sessions.rs`:** existing `use super::{...}` points
  at the crate root because `sessions` is a root module. New children
  (`sessions::project_ops`, `sessions::data_sources`) must use `crate::...`
  (and `super::...` only for scheduler-private items). Tests in
  `apps/freemixd/src/tests/sessions.rs` use `crate::sessions::...` and
  `sessions::SimulatedPacer`; those stay valid if `SimulatedPacer` remains
  `pub(super)` in `sessions.rs`.
- **`NativeProjectPlan` public surface:** keep `audio_route`,
  `audio_strip`, `audio_group`, `audio_group_level`, audio setters, scene
  refresh, `set_grades`, `stinger_frame_request` signatures and path stable.
  `apps/freemixd/src/native_daemon.rs` calls the audio setters directly
  (`3185-3238`), and integration tests construct plans with
  `NativeProjectPlan::compile` (`crates/services/fm-daemon-native/tests/virtual_inputs.rs`).
- **Audio `NativeMasterRuntime` literal tests:** tests at `native_media.rs:13574`
  and `13626` construct the struct directly. Move them into the audio test
  module or add a test-only builder; do not make all master fields `pub`.
- **`block_on`/executor helper:** shared by runtime, render, source,
  readback and tests. Keep one `pub(super)` helper at the module root; do not
  copy it into each extracted file.
- **Production helpers in test section:** `20825-20984` are production
  functions between `latest_frame_tests` and `pushed_audio_mapping_tests`.
  Move them to `audio/source.rs` (or a production mapping module) before
  moving the tests; leaving them behind under a test-only location breaks
  non-test builds.
- **Test module coupling:** the single `mod tests` (`12845-20567`) accesses
  almost every section's internals and uses the shared helper cluster
  (`12882-13656`). Splitting production code first while leaving tests in the
  root is acceptable only if moved internals get `pub(super)`/test-visible
  access and tests import `super::{plan, audio, gpu}`; preferably move each
  ownership slice's tests in the same reviewable step, and keep
  cross-module render/plan integration tests in a shared `tests/integration`
  module.
- **`sessions` project operations integration risk:** `autosave_recovery.rs`
  and `project_switch.rs` are process-level tests (default simulated daemon,
  no GPU required) covering recovery/bundle/switch and multiple refusal paths,
  including missing destination/interruption cases
  (`apps/freemixd/tests/project_switch.rs:656,698,749,785`). They must remain
  green. The bundle reply loop's in-flight decrement and reply ordering
  (`sessions.rs:1350-1364`, `3820-3903`) are the highest-risk details.
- **`sessions` data polling risk:** `title_row_sources_persist_and_resume`
  (`5533-5572`) and the `TitleRowSourceRequest`/loop call ordering
  (`1524-1535`, `4152-4159`). Preserve sidecar path (`title-data-sources.v1`),
  atomic temp+rename save, HTTP/file source behavior and `SetTitleRow`
  idempotency/authority path.
- **Native test gating:** `fm-daemon-native` unit tests include GPU tests that
  skip without an adapter; `apps/freemixd/tests/native_sessions.rs` needs
  `native-media` + FFmpeg/GPU and is `cfg(unix)`;
  `native_media_metal.rs` is macOS + `native-media`; `virtual_inputs` runs
  without GPU. Keep their cfg gates and test names unchanged.

## 6. Recommended sequence of small reviewable changes

Each step is mechanical, compiles on its own, and keeps all existing tests
green. Stop/revert any step that changes wire ordering or test behavior.

1. **Step 1 — extract `sessions::project_ops`**
   - Add `apps/freemixd/src/sessions/project_ops.rs`, move
     `ProjectRecoveryFailure` and the five recovery/status/switch methods,
     add `ProjectOperations` owning the bundle channel/in-flight count.
   - Replace the three `Runtime` fields and update three dispatch arms,
     handshake status call, and loop bundle drain.
   - Keep scheduler/admission/reply logic in `sessions.rs`.
   - Check: `cargo fmt --all --check`; `cargo check -p freemixd --all-targets`;
     `cargo test -p freemixd --test autosave_recovery --test project_switch`.
2. **Step 2 — extract `sessions::data_sources`**
   - Add `apps/freemixd/src/sessions/data_sources.rs`; move title source
     types/helpers/poll; replace `Runtime::title_row_sources` with
     `TitleDataSources`; move `title_row_sources_persist_and_resume`.
   - Update loop poll call and `TitleRowSourceRequest` dispatch arm; leave
     clocks and all other pollers in the scheduler.
   - Check: `cargo check -p freemixd --all-targets`;
     `cargo test -p freemixd --lib` plus `process` target (or the title
     source tests in it if added later). `sessions.rs` should now be mostly
     peer/scheduler/dispatch code; record the before/after line count.
3. **Step 3 — make `native_media.rs` a facade and extract planning**
   - Add `native_media/plan/` and move planning types/helpers/`NativeProjectPlan`
     (`96-1922`, `2195-2463`), keeping `block_on` shared at root.
   - First keep `NativeProjectPlan` audio fields/methods in `plan/mod.rs`
     (mechanical move only), then in a second small commit add
     `plan/audio.rs` with `AudioPlanState` and forwarding delegates. Move
     plan-only tests with it or expose `pub(super)` items.
   - Check: `cargo test -p fm-daemon-native --lib` and
     `cargo test -p fm-daemon-native --test virtual_inputs`.
4. **Step 4 — extract audio runtime (`native_media/audio/`)**
   - Move `NativeAudioLimits`/`NativeMasterError`, audio source/validation/
     decode worker/mapping helpers (including `20825-20984`), mix plan helpers
     and `NativeMasterRuntime`/stinger runtime into `audio/*`.
   - Re-export `NativeMasterRuntime`, `NativeAudioLimits`, `NativeAudioMeters`,
     `NativeMasterError`, `NativeStingerAudioRuntime`, etc. from the facade.
   - Move audio tests and shared audio test helpers; use narrow accessors for
     stinger/tests. Check `cargo clippy -p fm-daemon-native --all-targets -- -D warnings`
     plus lib tests.
5. **Step 5 — extract GPU/source (`native_media/gpu/`)**
   - Move source types/validation/registry/playback + source `impl
     NativeMediaRuntime` methods into `gpu/source.rs`; move grade upload to
     `gpu/grades.rs`; runtime/readback to `gpu/runtime.rs` (or
     `gpu/readback.rs` if needed); render methods/helpers to `gpu/render.rs`.
   - Define `NativeMediaRuntime` once in `gpu/mod.rs`; keep all public facade
     re-exports. Move source/GPU tests with their modules; keep
     cross-module integration tests in `native_media/tests/integration.rs`.
   - Check: `cargo test -p fm-daemon-native --all-targets`; on macOS run
     `cargo test -p freemixd --test native_media_metal --features native-media`;
     run `FM_REQUIRE_NATIVE_MEDIA=1 FM_REQUIRE_FFMPEG=1 cargo test -p freemixd --test native_sessions --features native-media`
     where the host has a native adapter/FFmpeg.
6. **Step 6 — state-duplication cleanup (done in source)**
   - The published Master meters now have one shared owner
     (`PublishedAudioMeters`) with the session loop as sole publisher, and
     `NativeDaemon.display_project`/`display_project_revision` are replaced
     by `ControlService::show()`'s live `ShowState` view for overlays. The
     focused tests and Linux sandbox verification are recorded in the Status
     section above.
   - Optional `fm-daemon-render` split if file-size/lint pressure returns:
     `monitor_tap.rs` can become `monitor_tap/{encode,state,simulated,worker}.rs`
     inside the existing crate, preserving `fm_daemon_render::monitor_tap::*`.
     Do not couple this to the native split or move its caches into sessions.

Final verification per repository policy after all steps:
`cargo fmt --all --check`,
`cargo check --workspace --all-targets --all-features`,
`cargo test --workspace --all-targets --all-features`,
`cargo clippy --workspace --all-targets --all-features -- -D warnings`,
`cargo run -p xtask -- parity check`, `cargo run -p xtask -- deps check`,
`cargo run -p xtask -- matrix check`.
