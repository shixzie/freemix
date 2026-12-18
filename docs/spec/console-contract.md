# Studio console contract

Status: captured baseline for roadmap step 1.2 (2026-12-17)

Scope: the current egui Studio shell (`fm-ui-egui`, `freemix-studio`) and the
toolkit-free model slices in `fm-ui-model` that a future Rune shell is meant to
share. This is an inventory of what the source currently does, not a new
product promise. Where a protocol comment or older prose disagrees with the
running code, the source classification is recorded here and the disagreement
is listed under [Current failures and gaps](#8-current-failures-and-gaps).

This capture is source-derived; no acceptance suite was re-run for the document.
All paths are from the repository root.

## 1. Source map

| Area | Source of truth |
|---|---|
| Operator intents | `crates/ui/fm-ui-egui/src/lib.rs`: `StudioIntent`, `ExternalStudioAction`, `RecordingAction`, `InputAudioStripUpdate`, `StudioUiState`, `ControlGate`/`StudioConnectionStatus` wrappers, `recording_action`, `external_intent` |
| Worker dispatch, payloads, queue, recovery | `apps/freemix-studio/src/worker.rs`: `PendingIntents`, `coalesce_adjacent_intent`, `intent_payload` (public as `studio_intent_payload`), `handle_worker_intent`, `begin_intent`, `consume_command_sequence`, `runtime_state`, `require_snapshot_reconnect`, `ReconnectWait` |
| Toolkit-free workflow state | `crates/ui/fm-ui-model/src/switching.rs` (`SwitchingIntent`, `ControlGate`, `Refusal`, `SessionPermissions`), `fade_to_black.rs`, `manual_transition.rs`, `mixer.rs` (`MixerIntent`, `MixerGate`, `MixerAvailability`, `mixer_availability`), `output_workflow.rs` (`OutputIntent`, `OutputGate`, `RecordingState`, `StreamWorkflowState`), `monitor_frames.rs` (`FrameStore`, `FrameState`), `input_workflow.rs`, `overlay_workflow.rs`, `playback_workflow.rs`, `title_workflow.rs`, `cue_workflow.rs`, `script_workflow.rs`, `device_workflow.rs`, `command_queue.rs` (`PendingQueue`), `meter_ballistics.rs` (`MeterBallistics`), `title_editor.rs` + `title_editor/bridge.rs`, `input_lifecycle.rs`, `cue_lists.rs`, `shortcuts.rs` |
| Authoritative permissions | `crates/services/fm-auth/src/policy.rs` (`Role`, `Permission`, `Policy::production`); `crates/services/fm-control/src/lib.rs` (`command_class`, `additional_command_class`); `crates/services/fm-control/src/action_authority.rs` (cue/script/shortcut action classes) |
| Controls and gating | `crates/ui/fm-ui-egui/src/`: `transitions.rs`, `fade_to_black.rs`, `mixer.rs`, `strip_fx.rs`, `outputs.rs`, `stream_control.rs`, `stream_targets.rs`, `input_bank.rs`, `input_catalogue.rs`, `input_lifecycle.rs`, `overlays.rs`, `titles.rs`, `cues.rs`, `user_shortcuts.rs`, `gating.rs`, `keymap.rs`, `console_keymap.rs`, `key_profiles_ui.rs`, `midi_bindings.rs`, `hid_bindings.rs` |
| Host ingress | `apps/freemix-studio/src/native.rs` (`drain_osc`, `drain_midi`, `drain_hid`, `refresh_midi_feedback`), `osc.rs`, `midi.rs`, `hid.rs`; `crates/ui/fm-ui-egui/src/lib.rs` (`receive_midi`, `receive_hid`, `midi_feedback`, `console_action`) |
| Labels and localization | `crates/ui/fm-ui-model/src/i18n/messages.rs` (`Msg` + English), `i18n/es.rs` (Spanish table), `i18n/mod.rs` (`Locale`, `Language`), `i18n/refusal.rs` (typed daemon refusals), `i18n/output_failure.rs` (recorder/stream failure codes), `crates/ui/fm-ui-egui/src/l10n.rs` |
| Evidence | `crates/ui/fm-ui-egui/src/hover_audit.rs`, `crates/ui/fm-ui-egui/tests/hover_audit.rs`, `crates/ui/fm-ui-egui/src/offscreen.rs`, `docs/progress/README.md` + `docs/progress/*.png` |
| Deterministic fixtures | `crates/ui/fm-ui-model/src/tests.rs`, `apps/freemix-studio/tests/tbar_consistency.rs`, `apps/freemix-studio/tests/studio.rs`, `crates/ui/fm-ui-egui/src/hover_audit.rs` |

## 2. Shared control contract

### 2.1 Permissions and roles

`Policy::production` (`fm-auth`) grants:

| Role | Permissions |
|---|---|
| `Viewer` | `view_status` |
| `Graphics` | `view_status`, `edit_project` |
| `Audio` | `view_status`, `control_audio` |
| `Operator` | `view_status`, `select_preview`, `transition`, `control_audio` |
| `Admin` | all of the above plus `edit_project`, `manage_users` |

Studio reduces the handshake's permission strings to four booleans on
`StudioUiState` (`runtime_state` in `worker.rs`): `can_select_preview`,
`can_transition`, `can_control_audio`, `can_edit_project`; `StudioUiState::control_gate`
and `SessionPermissions` expose them to control code. `ControlPermission` is
`SelectPreview`, `Transition`, `ControlAudio`, `EditProject`.

The server is the authority: `fm-control::command_class` maps every
`CommandPayload` to a `CommandClass`; a denial is `permission_denied`. Cue
GO/arm, script runs, and shortcut fires also require the class of every action
they can run (`action_authority.rs`, `additional_command_class` for a title take
that carries field values).

### 2.2 Gate order and typed refusals

`ControlGate::control_refusal` in `fm-ui-model/src/switching.rs` checks in this
order: connection (`Ready` else a connection refusal), synchronized view,
permission, then — for `SelectPreview` and `Transition` only — manual transition
in flight, then timed transition in flight (`SwitcherState::bus_change_in_flight`
= desired PGM/PVW differs from realized PGM/PVW).

| `Refusal` | `Msg` key | English text |
|---|---|---|
| `ProtocolMismatch` | `ReasonProtocol` | the daemon did not select the current protocol |
| `ConnectionFailed` | `ReasonConnectionFailed` | the control connection failed |
| `NoConnection` | `ReasonNoConnection` | there is no control connection |
| `NotReady` | `ReasonNotReady` | the control connection is not ready yet |
| `NotSynchronized` | `ReasonNotSynchronized` | project state is not synchronized yet |
| `PermissionDenied(SelectPreview)` | `ReasonNoSelectPreview` | this session lacks the select_preview permission |
| `PermissionDenied(Transition)` | `ReasonNoTransition` | this session lacks the transition permission |
| `PermissionDenied(ControlAudio)` | `ReasonNoControlAudio` | this session lacks the control_audio permission |
| `PermissionDenied(EditProject)` | `ReasonNoEditProject` | this session lacks the edit_project permission |
| `ManualTransitionInFlight` | `ReasonManualInFlight` | a manual T-bar transition is in progress |
| `TransitionInFlight` | `ReasonTransitionInFlight` | a transition is in progress; wait for it to finish |
| `NoManualActive` | `ReasonNoManualActive` | no manual transition is active |
| `StateDisallows` | `ReasonStateDisallows` | the current state does not allow it |
| `UnknownInput(id)` | `ReasonUnknownInput` | the input no longer exists |

`Refusal::text(locale)`/`Refusal::english()` feed disabled tooltips and
refusals (e.g. Spanish `esta sesión no tiene el permiso transition`).
`fm-ui-egui/src/gating.rs::Hint` appends `Unavailable: {reason}` for disabled
controls; `unavailable_reason` falls back to `ReasonStateDisallows` when the
session gates pass. Server rejections with a typed `RefusalReason` are worded
by `i18n/refusal.rs` (`command_refusal_text`) rather than the daemon's English;
untyped rejections keep the server text.

### 2.3 Queue, payload and confirmation pipeline

- Every `StudioShell` action emits a `StudioIntent`; the native shell submits
  it through `PendingIntents` (`worker.rs`), a `PendingQueue<StudioIntent>` with
  `REQUEST_CAPACITY = 16`. Adjacent intents are offered to
  `coalesce_adjacent_intent`; only replaceable values merge. Ordered commands
  never merge: `SwitchingIntent::is_ordered()` is always true, Fade-to-Black
  never coalesces, and manual T-bar only merges adjacent `SetPosition` values
  (never across start/commit/cancel).
- Coalescing families in `coalesce_adjacent_intent`: audio strip updates for the
  same input merge changed fields; group level replaces; monitor level and aux
  bus level replace; strip DSP replaces for the same target and gesture token;
  duplicate inventory/device/clock/status/recovery requests collapse; input
  thumbnails and exact preview requests are latest-wins; plugin status is its
  own latest-wins group; a grade drag for the same target replaces.
  `PendingQueue::push_with` returns `QueueFull` rather than dropping. During
  reconnect, `WorkerRecovery::defer_intent` uses a second bounded queue of
  `DEFERRED_INTENT_CAPACITY = 16`; `Title` commands bypass that deferred cap via
  `exceeds_capacity_allowed`.
- `begin_intent` resolves the payload with `intent_payload` against the latest
  `ClientView`, requires a synchronized view for the expected revision (except
  base-revision intents: `Title`, `TitleAnimation`, `SceneAnimation`,
  `AnimationPreset`, `SceneLayer`), allocates an idempotency key
  (`nonce:sequence`), queues the command, and publishes optimistic desired
  state before I/O (notably Preview selection).
- `intent_payload` is not a second command bus for non-commands: title/scene/
  replay/multiview previews, display/capture/system-audio/audio-output lists,
  clocks, project recovery/bundle/switch, web access, thumbnails, paged-page
  requests, health alerts and similar requests return `Err(... not a command)`
  and are handled by `handle_preview_request` or event processing.
- `consume_command_sequence` waits for `CommandResult`: `Rejected` publishes the
  typed refusal/error and stops; `Accepted { revision }` then waits for the
  durable `Event` at that revision and the `RuntimeEvent` (realization) at that
  revision before publishing the updated state. At most `MAX_COMMAND_RECORDS =
  8` records are consumed per response; a mismatched command id or unexpected
  revision is a fatal worker failure. A command that cannot be proven applied
  or rejected (server receipt mismatch) becomes a `TerminalUncertaintyNotice`.
- Confirmations are state transitions, not modal prompts, unless a workflow
  below says otherwise: the operator sees optimistic desired state followed by
  daemon realization in the replicated view. Rejected command refusals are
  queued up to `MAX_QUEUED_REFUSALS = 32` per unread state so a later meter or
  frame publication cannot swallow them. `StatePublisher::publish` is latest
  state with one-shot title/refusal updates merged into the next publication.
- `StudioUiState` keeps pending command count and per-workflow pending flags
  (`recording_pending`, `stream_pending`, `stream_group_pending`,
  `catalogue_pending`). Toasts are bounded (4 visible; pending/success keys
  update in place; notices 5 s, errors 8 s, pending 20 s).

### 2.4 Reconnect and recovery behaviour shared by every workflow

- Connection statuses: `Launching`, `Connecting`, `Synchronizing`, `Ready`,
  `Backoff`, `Disconnected`, `Failed`, `ProtocolMismatch`
  (`StudioConnectionStatus::operator_label`); controls are enabled only in
  `Ready` (`controls_enabled`). While not Ready, the console shows the centered
  status card (`CardSynchronizing`, `CardConnecting`, `CardReconnecting`,
  `CardReconnectAttempt`, `CardProtocol`, `CardDisconnected`, `CardFailedDetail`,
  `CardLastError`, `CardControlsDisabled`) and regions without a view show
  `NO STATE`/`— SOURCES`/`— TARGETS`.
- Worker timings: `IO_POLL_INTERVAL = 25 ms`, `HEARTBEAT_INTERVAL = 5 s`,
  `PEER_WAIT_TIMEOUT = 5 s` (2 s in tests); reconnect delay comes from
  `runtime.session().reconnect_backoff()` and is surfaced as
  `ReconnectStatus { attempt, delay_ms }` (`lifecycle_reconnect`).
- On a transport/resync failure the worker records
  `recovery.realization_uncertain` when a view exists, sets
  `recovery.reconnect_wait`, and keeps `pending_command` for replay. On
  reconnect in `SyncMode::Snapshot`, realization uncertainty clears. On a resume
  path uncertainty stays set and `require_snapshot_reconnect` injects a
  snapshot-only `DurableGap` to force an authoritative refresh. `resume_pending_command`
  first finishes a still-open command record or clears it if terminal, and
  deferred intents are flushed/coalesced; deferred rejections are counted in
  the error text.
- Terminal uncertainty ledger capacity is `TERMINAL_UNCERTAINTY_CAPACITY = 8`
  and is not evicted during a worker lifetime; once full, commands are not
  sent and the operator is told to restart Studio.
- A heartbeat failure disconnects, marks realization uncertain when a view
  exists, and enters backoff. A supervised daemon exit disconnects and backs off
  with `Supervised daemon exited with code …; reconnecting after bounded
  backoff`. An accepted project switch forces a transport reconnect after the
  daemon's clean restart. A panicked/stopped worker settles the UI to `Failed`
  (`reconcile_finished_worker`).
- During backoff/disconnect all UI gates refuse (controls disabled). MIDI/HID
  actions produce no intent; OSC fires that cannot pass `external_intent`/cue
  gates are counted as `osc_rejected` and produce an external notice. Edits
  already in flight are reconciled from the snapshot; a snapshot resumption
  carries realized routing and reconciles accepted pending commands (tested in
  `fm-ui-model`).

## 3. Workflow inventory

Fields below are the contract requested for each family: permission, command
payload, confirmation, realized state, refusal, reconnect behaviour and EN/ES
label keys. All message keys live in `crates/ui/fm-ui-model/src/i18n/messages.rs`
and have Spanish entries in `es.rs` (validated by `i18n/tests.rs`).

### 3.1 Preview, Cut and Fade

- Permission: `SelectPreview` for `SelectPreview(input)`; `Transition` for `Cut`
  and `Fade`. Checked by `ControlGate::resolve`; Preview also refuses an input
  not in `view.inputs` (`Refusal::UnknownInput`).
- Payload: `SelectPreview { input: WireInputId }`, `Cut`, `Fade {
  duration_frames }` through `SwitchingIntent::command_payload`; worker
  `intent_payload` delegates to the same mapping. All three are ordered and
  never coalesce; the bounded queue rejects on saturation rather than dropping.
- Confirmation: no prompt. Optimistic Preview desired state is published in
  `begin_intent`; accepted commands wait for durable + runtime revisions.
  Monitor headers/tally chips distinguish desired and realized
  (`TallyPreview`/`TallyPreviewDesired`, `TallyProgram`/`TallyProgramDesired`);
  monitor frames are badged `BadgeSimulated`/`BadgeStale`.
- Realized state: `SwitcherState.desired` / `realized` `BusSelection` (program,
  preview); `bus_change_in_flight` blocks Cut/Fade/Preview until matched;
  focus/menu wiring lives in `transitions.rs::draw_auto_transitions`,
  `input_bank.rs` tiles (`TileCutHover`, `CutKey`) and `keymap.rs`.
- Refusal: `ReasonNoSelectPreview`, `ReasonNoTransition`, `ReasonNotReady`,
  `ReasonNotSynchronized`, `ReasonManualInFlight`, `ReasonTransitionInFlight`,
  `ReasonUnknownInput`; input bank notes `NotePreviewCutUnavailable`/
  `NoteCutUnavailable`.
- Reconnect: standard; `ControlGate::from_switcher` recomputes from the snapshot
  and fixtures assert the same refusals under backoff, stale snapshots and
  permission denial.
- EN/ES labels: `TallyPreview` `PREVIEW`/`PREVIO`; `TallyProgram`
  `PROGRAM`/`PROGRAMA`; `CutKey` `CUT`/`CORTE`; `FadeKey` `FADE`/`FUNDIDO`;
  `AutoFadeHover`, `ShortcutCut`, `ShortcutFade`, `TileCutHover`,
  `StatusBarKeyHints`.

### 3.2 Other automatic mixes, favourites and Stingers

- Permission: `Transition` for Wipe, AlphaFade, Slide, Zoom, generic
  `Transition { kind }`, Stinger firing and favourite assignment
  (`fm-control::command_class` puts `SetTransitionFavorite`, `Stinger`,
  `ConfigureStinger`, `RemoveStinger` in `Transition`; the UI also blocks
  Stinger slot setup while the project padlock is engaged and during a manual
  transition, see `stinger_config.rs`).
- Payload: `AlphaFade { duration_frames }`, `Slide { duration_frames }`,
  `Zoom { duration_frames }`, `Wipe { duration_frames }`, `Transition { kind,
  duration_frames }` (`MORE_KINDS` adds VerticalWipe, VerticalSlide, Fly,
  FlyRotate, Cube, CubeZoom, CrossZoom, Merge), `Stinger { slot,
  duration_frames }`, `SetTransitionFavorite { slot, favorite }`. Favourites
  are `Cut` / `Transition { kind, duration_frames }` / `Stinger { slot,
  duration_frames }` via `transitions.rs::favorite_intent`; the shared duration
  is the shell's `transition_duration_frames`.
- Confirmation: no prompt. `TransitionGate::from_state` /
  `transition_availability` gate every automatic key; Stinger cards fire only
  when replicated readiness is `READY` (`stinger_card_click`,
  `StingerCardFire`), otherwise select the configuration card. Stingers tab
  Configure supports `AssignStingerMedia` (`ConfigureStinger`) and
  `RemoveStinger`; configured slots keep their settings, unconfigured slots get
  preload true, `MixWithProgram`, `Cut` fallback and half the shared duration
  as default cut point (`resolve_stinger_assignment`).
- Realized state: desired/realized switcher as in 3.1; Stinger slots from
  `view.stingers` (`StingerStatus.readiness`: `READY`, `MISSING`,
  `UNCONFIGURED`, `NOT REQUESTED`, `STATE UNAVAILABLE`); transition in flight
  blocks start/auto keys; manual in flight blocks Stinger setup and auto keys.
- Refusal: `ReasonNoTransition` plus gate order; `ReasonManualInFlight`,
  `ReasonTransitionInFlight`, `ReasonStateDisallows`, `ReasonStingerSlotNotConfigured`,
  `StingerCardCannotFire`, `StingerLockedHover`; server typed refusals via
  `i18n/refusal.rs`.
- Reconnect: standard; Stinger readiness and favourites come from the snapshot;
  pending command reconciled before controls re-enable.
- EN/ES labels: `TransitionCut`/`TransitionFade`/`TransitionWipe` (`CUT`/`CORTE`,
  `FADE`/`FUNDIDO`, key `WipeKey` `WIPE`/`CORTINA`), `TransitionAlphaFade`
  (`Alpha fade`/`Fundido alfa`), `TransitionSlide`, `TransitionZoom`,
  `TransitionFly`/`FlyTurn`/`Cube`/`CubeZoom`/`CrossZoom`/`Merge`,
  `MoreTransitionsKey` `MORE`/`MÁS`, `FavoritesLabel` `FAVOURITES`/`FAVORITAS`,
  `AssignFavorite`, `StingerSlotsEllipsis`, `StingerReady` `READY`/`LISTO`.

### 3.3 Fade to Black

- Permission: `Transition`. `FadeToBlackGate`/`FadeToBlackAvailability` in
  `fm-ui-model/src/fade_to_black.rs`; output selection and per-output
  duration/curve edits (`SetFadeToBlackOutput`, `SetFadeToBlackOutputDuration`,
  `SetFadeToBlackCurve`) are also `Transition`.
- Payload: `FadeToBlackIntent::Set { active, duration_frames }` resolves to
  `CommandPayload::FadeToBlack { active, duration_frames }`; `Toggle` resolves
  to the opposite of the latest confirmed desired `target_active`, or
  `Refusal::NotSynchronized` / `StateDisallows` without a desired state. Ordered;
  never coalesces.
- Confirmation: no prompt. Explicit `Set` is allowed while a timed transition is
  in flight (the daemon accepts it), but refused while a manual T-bar is in
  flight; `Toggle` goes through the full transition gate and is blocked by
  either in-flight state. The panel shows desired `target_active` and realized
  `FadeToBlackState { target_active, position }` with `FtbProgramLive`,
  `FtbProgramBlack`, `FtbFading`, `FtbRestoring`, `FtbBlackRequested`,
  `FtbLiveRequested`, plus the `FTB` badge on the Program canvas; the simulated
  monitor note states FTB is not composited into the preview image.
- Refusal: `ReasonNoTransition`, `ReasonNotReady`, `ReasonNotSynchronized`,
  `ReasonManualInFlight`, `ReasonTransitionInFlight`, `ReasonStateDisallows`;
  without a desired state the status reads `FtbStateUnavailable`; the outputs
  menu (`FtbOutputs`/`FtbOutputsHover`, own duration `FtbOwnDuration` and curve
  `FtbCurveLabel`) checks the same Transition gate per control.
- Reconnect: desired target and position are replicated in the snapshot; the
  deterministic fixture applies a later desired-target event and proves Toggle
  resolves from the newest state; typed refusal fixture covers denial,
  disconnect and in-flight states.
- EN/ES labels: `FadeToBlack` `Fade to black`/`Fundido a negro`; `FtbOnKey`
  `FTB  ON`/`FTB  ACTIVO`; `FtbHover`, `FtbReverseHover`, `FtbDurationHover`,
  `FtbProgramLive` `PROGRAM LIVE`/`PROGRAMA EN VIVO`; `FtbProgramBlack`
  `PROGRAM BLACK`/`PROGRAMA EN NEGRO`; `FtbOutputs` `Outputs {affected}/{total}`/
  `Salidas {affected}/{total}`; `FtbCurveEase`, `FtbCurveLinearHover`.

### 3.4 Manual T-bar

- Permission: `Transition`. `ManualTransitionGate` / `ManualTransitionAvailability`
  in `fm-ui-model/src/manual_transition.rs`.
- Payload: `StartManualTransition { kind }`,
  `SetManualTransitionPosition { position }`, `CommitManualTransition`,
  `CancelManualTransition`. `TBarGesture` (`Start`, `MoveTo`, `Step`, `Commit`,
  `Cancel`) is reduced by `t_bar_intents` for the lever, console keys, OSC and
  external controllers; one drag replaces the previous position, and
  `coalesce_adjacent` merges only adjacent `SetPosition` values, never across
  start/commit/cancel. Position is basis points `0..=10000`
  (`ManualTransitionPosition`); keys are `T` start, `PgUp`/`PgDn` 10 % steps,
  `End` commit, `Esc` cancel (`t_bar_key_gesture`,
  `T_BAR_KEY_STEP_BASIS_POINTS`; `Esc` first closes open menus/dialogs).
- Confirmation: no prompt. Starting needs ready + view + `transition` and no
  manual or timed transition in flight; driving/commit/cancel need an active
  desired transition. Status card shows desired kind/from/to/position, travel
  percentage, `Syncing` while desired differs from realized, and
  `ManualUnconfirmed` when not yet confirmed. `Transitions` column gates manual
  start keys, position field, lever and terminal keys on the same types.
- Realized state: `ManualTransitionStatus` desired and realized
  `Inactive`/`Active(ActiveManualTransition { kind, from, to, interval_start,
  position })`; `tbar_consistency.rs` drives lever, keys, OSC and protocol API
  through one scripted sequence (start, steps, reversal, commit; start, steps,
  cancel) and compares commands and rendered Program frames.
- Refusal: `ReasonNoTransition`, `ReasonManualStartFirst`,
  `ReasonManualInFlight`, `ReasonTransitionInFlight`, `ReasonNoManualActive`,
  `ReasonStateDisallows`, `ReasonNotReady`, `ReasonNotSynchronized`.
- Reconnect: desired manual transition is part of the snapshot; pending command
  resume applies standard recovery; keyboard/OSC gates use the same replicated
  availability, so stale/backoff state refuses rather than queues a gesture.
- EN/ES labels: `ManualTBarHeading` `Manual T-bar`/`T-bar manual`; `TBar`
  `T-BAR`; `TBarPercent` `T-BAR {percent}`; `ManualLabel` `MANUAL`;
  `CommitKey` `COMMIT`/`COMPLETAR`; `CancelKey` `CANCEL`/`CANCELAR`;
  `PositionHover`, `TBarHoverActive`, `TBarHoverReady`, `TBarHoverIdle`,
  `ManualStateActive`, `ManualStatusHover` (`Desired:`/`Realized:` →
  `Pedido:`/`Realizado:`); `TBarHoverActive` Spanish in `es.rs`.

### 3.5 Secondary mixes

- Permission: configuration/removal (`SetSecondaryMix`, `ClearSecondaryMix`) is
  `EditProject` and padlocked; cut, timed transition, fade to black and T-bar
  operations (`SecondaryMixCut/Transition/FadeToBlack/TBarStart/TBarPosition/
  TBarCommit/TBarCancel`) are `Transition` (`fm-control::command_class`).
- Payload: one `CommandPayload` per `StudioIntent::SecondaryMix*` variant
  (`worker.rs::intent_payload`); UI in `secondary_mixes.rs` opens from
  `MenuSecondaryMixes` and renders `WireSecondaryMixState` via `live_text`.
- Confirmation/realized: no prompt; live state from the replicated secondary
  mix state; configuration edits show `SecondaryMixEditLocked` under a padlock.
- Refusal/reconnect: standard gate + `unavailable_reason`; no dedicated
  toolkit-free model slice yet (see gaps).
- Labels: `SecondaryMixesTitle`, `MenuSecondaryMixes`,
  `SecondaryMixPreviewProgram`, `SecondaryMixCut`, `SecondaryMixFade`,
  `SecondaryMixFadeBlack`, `SecondaryMixTBar*`.

### 3.6 Mixer, meters, buses and DSP

- Permission: the server classifies every `SetInputAudioStrip` and
  `AudioMixer(_)` payload as `ControlAudio` (`fm-control::command_class`).
  The strip grid gates all editing on ready + view + `can_control_audio`
  (`mixer.rs::draw_mixer`); the bus mixer gates faders/mutes/sends with
  `can_control_audio` and labels/devices/DSP/output routing with
  `can_edit_project` — see gaps for the mismatch. The toolkit-free
  `fm-ui-model/src/mixer.rs` slice now models this: `MixerGate` keeps
  `can_control_audio`/`can_edit_project` separate, `MixerAvailability` has
  `audio`, `project_edit`, `output_devices = audio && project_edit`, and
  `MixerIntent::permission` assigns `ControlAudio` to live strip/group/monitor/
  aux-level/DSP intents and `EditProject` to `RenameAuxBus`, `SetAuxBusDsp`,
  `SetAuxBusDevice`, `SetAuxBusOmt`, `SetOutputBus`, `SetOutputMixMinus`.
  `MixerGate::resolve` validates ids, limits, labels and chains after the
  connection/view/permission gate (`Refusal::StateDisallows`/`UnknownInput`),
  and `MixerIntent::command_payload` completes a strip update from the latest
  strip. The egui shell and worker still emit the `StudioIntent` mixer variants
  in this capture; the model slice is the intended common reducer.
- Payload: `SetInputAudioStrip { input, gain_millidb, balance_basis_points,
  pan_basis_points, muted, soloed, follow_video, delay_samples, sends }` built
  from `InputAudioStripUpdate`; omitted fields are filled from the latest
  `view.input_audio_strips` by `resolve_input_audio_strip`. Strip labels/groups:
  `SetAudioStripLabel`, `SetAudioStripGroup`, `RenameAudioGroup`,
  `SetAudioGroupLevel`; `AudioMixer(AudioMixerOperation)` carries `SetLabel`,
  `SetGroup`, `RenameGroup`, `SetGroupLevel`, `SetGroupSolo`, `SetGroupParent`,
  `SetSoloMode`, `SetMonitorDevice`, `SetMonitorLevel`, `SetStripDsp`,
  `ResetLoudness`, `SetPluginChain`, `RenameAuxBus`, `SetAuxBusLevel`,
  `SetAuxBusDsp`, `SetAuxBusDevice`, `SetAuxBusOmt`, `SetOutputBus`,
  `SetOutputMixMinus`, `SetPluginChain`; `AudioPluginStatus` is a request, not a
  command. Controls in `mixer.rs`/`strip_fx.rs`: fader (double-click 0 dB,
  Up/Down ±0.5 dB, taper), dB entry, balance, pan, M, S, AFV, strip label,
  group picker, VCA group strips (fader, mute, solo, name, parent), Monitor
  strip (headphone device picker, level, mute, solo mode SIP/PFL/AFL, output
  state), Master strip, per-strip Master/A–G send keys with level/tap, bus
  mixer window (aux faders/meters/names/devices/OMT/DSP, output bus and
  mix-minus), strip FX window (polarity, high-pass, EQ, gate, expander,
  compressor, limiter, bypass, presets, copy/paste, loudness reset, plugin
  chain), `RequestAudioOutputDevices`.
- Confirmation: no prompt; drags send latest coalesced values
  (`SetInputAudioStrip` field merge, `SetAudioGroupLevel`, `SetMonitorLevel`,
  `SetAuxBusLevel`, same-target `SetStripDsp` under one gesture token). Meters
  are lossy display state, not commands: `MeterBallistics` advances by supplied
  `dt_ms`, holds peaks 1.5 s, falls 20 dB/s, latches clip at 0 dBFS until clicked
  (`clear_clip`), and marks meters stale after `METER_STALE_AFTER_MS = 1000`.
- Realized state: `view.audio_mixer` (`AudioMixerStatus`, groups, solo mode,
  monitor, aux buses), `view.input_audio_strips`, `AudioMetersMessage` peak/RMS/
  dynamics/loudness records; header shows `MetersUnavailable`, `MetersStale`,
  `ResetClips`, `MeterLegend`; peak readouts show `PeakClippedHover`,
  `PeakStaleHover`, `MeterClipMark`, `NoMeterSample`; monitor output state
  `MonitorOutputPlaying`/`MonitorOutputFailed`/`MonitorOutputIdle` and picker
  states `MonitorPickMissing*`, `MonitorPickListError*`, `MonitorPickListing*`.
- Refusal: `ReasonNoControlAudio`, `ReasonNoEditProject`, `ReasonNotReady`,
  `ReasonNotSynchronized`; `unavailable_reason` on every control; typed server
  refusal text through `i18n/refusal.rs`.
- Reconnect: strips, groups, sends, labels, monitor device and DSP state come
  from the snapshot; meters go stale after 1 s without a message and are
  cleared if the daemon sends no channel; pending audio commands are reconciled
  by the shared worker recovery; no audible state is synthesized locally.
- EN/ES labels: `FaderHover`, `BalanceHover`, `PanHover` (ES `PANO` prefix via
  `PanPrefix`), `MuteOnHover`/`SoloOnHover`/`AfvHover`, `StripLabelHover`,
  `StripGroupHover`, `GroupFaderHover`, `SoloModeSip/Pfl/Afl`,
  `MonitorStrip` (`MON`), `MonitorFollowsMaster` (`= MASTER`), `MasterStrip`
  (`MASTER`), `MeterLegend` `RMS · PEAK HOLD · CLIP`/`RMS · RETENCIÓN · CLIP`,
  `ResetClips` `RESET CLIP`/`BORRAR CLIP` (plural `RESET {count} CLIPS`/
  `BORRAR {count} CLIPS`), `MetersUnavailable`
  `METERS UNAVAILABLE`/`MEDIDORES NO DISPONIBLES`, `MetersStale`.

### 3.7 Recording

- Permission: `Transition` for `RecordStart`/`RecordStop` (daemon admission);
  Studio's `recording_action` additionally requires Ready + view +
  `can_transition`, the addressed slot not pending, and — for Start — the slot
  not reported unconfigured (`recorder_unconfigured` checks
  `RecorderRealizedState::Unavailable`). Stop is still offered for a desired-on
  slot even if reported unconfigured.
- Payload: `RecordingAction::Start(slot)` → `RecordStart { recorder }`;
  `Stop(slot)` → `RecordStop { recorder }`; two fixed slots
  (`RECORDER_SLOT_COUNT = 2`). Chords: `Ctrl+Shift+R` toggles REC 1
  (`RECORD_SHORTCUT`, `keymap.rs::output_chord_intents`).
- Confirmation: no prompt; one Start/Stop key per row follows the authoritative
  desired flag (`recording_action`); a second action on the slot is blocked
  while `recording_pending` (derived from unresolved commands in
  `recording_command_pending`). Shows `PENDING`/`RowCommandPending` until
  resolved.
- Realized state: `recording_desired` per slot (`view.recordings` via
  `recording_desired_slots`) plus optional lossy `RecorderStatusSample`
  (`recorder_realized`, Protocol 2.66): `RECORDING`/`STOPPED` from desired,
  `NOT CONFIGURED` for unavailable and not desired, `FAILED` + localized
  `OutputFailure` reason (`FailRecordingFolderNotWritable`,
  `FailRecordingFolderMissing`, `FailDiskFull`, etc. via
  `i18n/output_failure.rs`); detail can add free space (`RecorderFreeSpace`) and
  remaining time (`RecorderRemaining`). Header counts `SlotsCount`,
  `RecordingOfTotal`. Rows use `recorder_row` (`outputs.rs`).
- Refusal: `ReasonRecordingPending`, `ReasonRecorderNotConfigured`,
  `ReasonNoTransition`, `ReasonNotReady`, `ReasonNotSynchronized`; server
  rejection typed/localized; output row tooltip `RecorderRowHover` and
  `RowRecorderNotConfigured`.
- Reconnect: desired flags replayed from snapshot; pending record commands
  reconciled/settled by the worker; realized sample is optional and lossy, so
  rows fall back to desired wording while absent; `recording_pending` blocks a
  second click until the earlier command is terminal.
- EN/ES labels: `RecordingHeading` `Recording`/`Grabación`, `StartRecorder`
  `Iniciar grabador {slot}`, `StopRecorder` `Detener grabador {slot}`,
  `StartKey` `START`/`INICIAR`, `StopKey` `STOP`/`DETENER`, `Recording`
  `RECORDING`/`GRABANDO`, `Stopped` `STOPPED`/`DETENIDO`, `ShortcutRecord`,
  `ReasonRecordingPending` `an earlier recording command is still pending`/
  `un comando de grabación anterior sigue pendiente`.

### 3.8 Streaming

- Permission: `Transition` for `StreamStart`, `StreamStop`, `StreamRetry`,
  `StreamStartAll`, `StreamStopAll` (added to `CommandPayload` and used by
  `stream_control.rs`); target configuration/removal (`SetStreamTarget`,
  `RemoveStreamTarget`) is `EditProject`. `stream_action` requires Ready + view
  + `can_transition`, the target not in `stream_pending`, target present, Retry
  only while desired running, Start/Stop matching `StreamAction::for_stream`
  (the desired flag). `stream_group_action`/`group_unavailable_reason` require
  listed targets, `!stream_group_pending`, and something to change.
- Payload: `StreamAction::Start/Stop/Retry(target)` → `StreamStart { target }` /
  `StreamStop { target }` / `StreamRetry { target }`; `StreamGroupAction::StartAll/StopAll`
  → `StreamStartAll`/`StreamStopAll` (recording unaffected); `SetStreamTarget
  { target, config, stream_key, srt_passphrase }` with
  `SecretEdit` for key/passphrase (Debug hides new secrets) and
  `RemoveStreamTarget { target }`. Chords `Ctrl+Shift+O` start all and
  `Ctrl+Shift+K` stop all (`START_STREAMS_SHORTCUT`, `STOP_STREAMS_SHORTCUT`).
  Validation in `stream_targets.rs` returns field-specific errors
  (`StreamErrNameEmpty`, `StreamErrEndpointScheme`, `StreamErrKeyChars`,
  `StreamErrPassphraseChars`, etc.).
- Confirmation: no prompt for Start/Stop/Retry; rows show one Start/Stop key
  and `StreamRetryHover` for Retry. Adding/editing uses the destination dialog
  (`StreamDialogAddTitle/EditTitle`, `StreamDialogAddKey`/`SaveKeyHover`), and
  removal uses an explicit confirmation modal (`RemoveConfirm`,
  `StreamRemoveQuestion`, `StreamRemoveWarning`, `RemoveKey`, cancel focused by
  default) blocked while pending/configured in a cue or running (`remove_block`:
  `ReasonStreamPending`, `ReasonStreamNoConfig`, `ReasonStreamRunning`,
  `ReasonStreamInCue`). Per-target pending blocks that target's next action;
  group pending blocks group actions; a per-target pending command does not
  block the group action (test in `stream_control.rs`).
- Realized state: `StreamStatus { desired_running, realized }` from the
  replicated view, overridden by the newest lossy `StreamStatusSample` when one
  arrived (`stream_row` in `outputs.rs`): `LIVE`, `STARTING`, `RECONNECTING`,
  `CONGESTED`, `FAILED`, `NOT LIVE` (desired on, reported stopped), `OFF`,
  `UNAVAILABLE`; tone red only while reported live. Detail line carries counters
  (`RowStreamCounters`, `RowSegments`), local HLS segments/free space
  (`StreamDiagLocal`), or `RowRequestedNoSample`/`RowDesiredOff`; failures use
  `OutputFailure` keys (`FailConnectFailed`, `FailStreamKeyRejected`,
  `FailReconnectExhausted`, `FailOutputFolderNotWritable`, etc.). Headers use
  `TargetsCount`/`LiveOfTotal`.
- Refusal: `ReasonNoStreamTargets`, `ReasonStreamGroupPending`,
  `ReasonAllStreamsStarted`, `ReasonNoStreamsStarted`, `ReasonStreamPending`,
  `ReasonStreamNotStarted`, `ReasonStateDisallows`, `ReasonStreamNoOutputs`,
  `ReasonStreamTargetsFull`, plus `unavailable_reason(..., Capability::Transition)`;
  resolver preconditions `resolve_stream_action`, `resolve_stream_group`,
  `resolve_set_stream_target`, `resolve_remove_stream_target`.
- Reconnect: desired flags and last-confirmed realized state come from snapshot;
  `stream_pending`/`stream_group_pending` derived from unresolved commands; the
  daemon owns stream reconnect/backoff and Studio displays `RECONNECTING` and
  `StreamRetryHover` (Retry only while desired running); lossy samples do not
  invent state.
- EN/ES labels: `StreamsHeading` `Streams`/`Transmisiones`, `StartStreamTarget`
  `Iniciar el destino de transmisión «{name}»`, `StopStreamTarget`, `Live`
  `LIVE`/`VIVO`, `StreamNotLive` `NOT LIVE`/`NO EN VIVO`, `StreamOff`
  `OFF`/`APAGADO`, `StreamStarting`, `StreamReconnecting`, `StreamCongested`,
  `StreamRetryHover`, `ShortcutStartStreams`/`ShortcutStopStreams`, removal
  `StreamRemoveQuestion`/`StreamRemoveWarning`, `ReasonStreamPending`.

### 3.9 Inputs (bank, catalogue, lifecycle, preview/cut)

- Permission: Preview selection needs `SelectPreview`; Cut/double-click needs
  both `SelectPreview` and `Transition`. Rename, move, add, remove and
  lifecycle categories/colour/pause/close/duplicate/replace/import are
  `EditProject` (`fm-control::command_class`: `RenameInput`, `ReorderInputs`,
  `AddInput`, `RemoveInput`, `InputLifecycle`); `SetInputFreeze` is
  `Transition` in the same table; `CaptureFrozenStill` is a non-command request.
  Studio gates edits on `can_edit_project`, project/input padlocks and input
  limit 256 (`input_catalogue.rs`, `edit_history.rs`, `input_lifecycle.rs`).
- Payload: `AddInput { input, name, source }` (Studio chooses next free id),
  `RemoveInput { input }`, `RenameInput { input, name }`, `ReorderInputs {
  inputs }` built by `resolve_input_move` swapping one neighbour,
  `InputLifecycle(InputLifecycleOperation)` for duplicate/replace source/
  category/colour/pause/close/categories/import/batch, `SetInputFreeze { input,
  frozen }`, `CaptureFrozenStill { input }` (request), `SetInputVideoDelay`,
  `PickScreenCapture`, `RequestCaptureDevices`, `RequestSystemAudioDevices`,
  `RequestScreenCaptureTargets`, `InputThumbnails { enabled }` (subscription
  request). Input bank clicks emit `SwitchingIntent::SelectPreview`; double
  click/CUT emit Preview then Cut in order.
- Confirmation: Add input dialog (`AddInputKey` `ADD INPUT`), Replace source /
  Import files / Categories dialogs with confirm keys (`input_lifecycle.rs`);
  Remove input has an explicit confirmation modal (`RemoveConfirm`,
  `RemoveInputQuestion`, `RemoveInputWarning`, `RemoveKey`, cancel default).
  Catalogue requests raise a pending toast (`ToastAdding`/`ToastRemoving`) and
  resolve to `ToastAdded`/`ToastRemoved`, or refusal with `AddRefused`/
  `RemoveRefused` and typed `InUse*`/`Advice*` wording; 15 s without
  confirmation raises `ToastAddNotConfirmed`/`ToastRemovalNotConfirmed`.
- Realized state: `view.inputs` order, `input_names`, `input_lifecycle`
  (categories, colour, paused/closed/offline badges), `input_audio_strips`,
  `input_thumbnails` (FEED/SIM/stale; subscribe only while bank shown), paused/
  closed/offline badges. Remove is blocked with `ReasonOnProgram`,
  `ReasonOnPreview`, `ReasonInTransition`, `ReasonStingerMedia`,
  `ReasonOverlayOnAir`, `ReasonOverlayQueued`, `ReasonRemovalPending`,
  `ReasonInputLocked`, `ReasonProjectLocked`, `ReasonInputLimit`,
  `ReasonNoFreeId`; name validation `ReasonNameEmpty`, `ReasonNameTooLong`,
  `ReasonNameTooLongBytes`, `ReasonNameTaken`, `ReasonNameUnchanged`; move
  edges `ReasonInputFirst`/`ReasonInputLast`/`ReasonNeighbourLocked`.
- Reconnect: inputs, order, lifecycle and thumbnails come from snapshot;
  `catalogue_pending` and refusal trackers expire/clear on state changes;
  thumbnail subscription off/on reasserts via `InputThumbnails`. A stale
  `intent_payload` refuses removed inputs (`Input no longer exists` /
  `check_input_lifecycle`).
- EN/ES labels: `InputBank` `Input bank`/`Banco de entradas`, `AddInput`
  `Add input`/`Añadir entrada`, `AddInputEllipsis`, `RemoveInput`
  `Remove input`/`Quitar entrada`, `AddInputKey`, `RemoveKey`
  `REMOVE`/`QUITAR`, `RemoveInputQuestion`, `RemoveInputWarning`, `ToastAdded`,
  `InUseOnProgram`/`InUseOnPreview`, `RefuseUnavailable`
  `the daemon cannot change its inputs while running...` Spanish in `es.rs`;
  input tile labels `TileCutHover`, `CutKey`, `Tally*`, `NoteEditUnavailable`.

### 3.10 Titles

- Permission: field edits, Save, Update live, title-row, preview staging,
  scoreboard, crawl, field exposure and title animation edits are `EditProject`
  (though Take/OffAir are `Transition`; Take carrying field values also needs
  `EditProject` via `additional_command_class`). `TitleAccess` derives
  `edit_project` + `transition`; `TitleEditor::check` returns
  `TitleBlocked::{NotReady, NotPermitted, Pending, Stale, InvalidDraft,
  ContentTooLarge, OnAir, OffAir, NotPreviewed, NoChanges}`, rendered with
  `TitleBlocked*` / `TitleRejTooLarge` keys.
- Payload (via `title_payload` in `title_editor/bridge.rs`): `Save` →
  `SetTitleFields { input, base_revision, require: OffAir, fields }`; `Update` →
  `SetTitleFields { require: OnAir, ... }`; `Take` → `TakeTitle { input,
  channel, base_revision, fields }`; `OffAir` → `TitleOffAir { input }`.
  Related: `SetTitleRow`, `TitlePreview { Stage | Commit | Discard }`,
  `TitlePreview` exact preview request is non-command latest-wins,
  `RequestTitlePreviewState`, `TitleRowCursor`, scoreboard/crawl payloads,
  `SetTitleFieldExposure`.
- Confirmation: no modal; the editor explicitly previews fields (`TitlePreviewKey`,
  `TitlePreviewed`, `TitlePreviewHover`) before `Take`/`Update live`
  (`TitleBlockedNotPreviewed`). Stale concurrent edits show `TitleConflict`,
  `TitleConflictBanner`, `TitleRebase`, `TitleDiscardAll`; `TitleEditor` sends
  one command per title pending at a time and blocks further ops
  (`TitlePending` `Waiting for the server…`). Title command request/reply
  (`TitleUpdate`) is bracketed by `TitleCommand.request`; bridge holds replies
  until the named revision is replicated.
- Realized state: `TitleStatus` from `title_state`/snapshot (fields, phase,
  timeline), `TitlePhase`, preview canvas image (`StudioUiState.title_preview`),
  air badge from desired + confirmed overlays/program (`TitleOnProgram`
  `on Program`/`en Programa`, `TitleOnChannel` `on O{channel}`/`en O{channel}`,
  `TitleOff` `OFF AIR`/`FUERA DEL AIRE`, `OverlayOnAir`/`OverlayClearing`);
  rejection mapping `TitleRej*` (`TitleRejOnProgram`, `TitleRejMultipleOverlays`,
  `TitleRejLocked`, `TitleRejNotPermitted`, `TitleRejAlreadyOnAir`, etc.).
- Reconnect: `TitleAccess` retains edit/air permission flags and the editor
  keeps drafts across a disconnect so typing is not lost (`titles.rs`
  `title_access`); pending request is abandoned if the worker cannot answer
  (`TitleUpdate::Abandoned`) and title commands bypass the deferred queue cap
  while reconnecting; snapshot/title-state resynchronizes base and conflict
  state; worker `abandon_title_requests` on worker death.
- EN/ES labels: `TitleOpSave` `Guardar`, `TitleOpTake` `Take`/`Tomar`,
  `TitleOpUpdate` `Update live`/`Actualizar en vivo`, `TitleOpOffAir`
  `Off air`/`Retirar del aire`, `TitleConflict` `CONFLICT`/`CONFLICTO`,
  `TitlePreviewed` `PREVIEWED`/`PREVISUALIZADO`, `TitlesIntro`,
  `TitleBlockedOnAir`, `TitleRejOnProgram`.

### 3.11 Overlays

- Permission: `Transition` for Take, Update, Off, queue/next, transition cycle/
  set, position/border cycle, output inclusion (all in `Transition` class in
  `fm-control`); requires Ready + view + `can_transition`.
  `overlays.rs::toggle_intent` implements the profile key's overlay toggle
  (off while desired active, else Take Preview). Per-channel gates: Take needs
  a Preview source (`ReasonNoPreviewSource`), Update needs an active channel
  showing a different source (`ReasonOverlayUpdate`), Take Next needs a queued
  source (`ReasonOverlayQueueEmpty`), off needs the channel not already off
  (`ReasonOverlayAlreadyOff`).
- Payload: `TakeOverlay { channel, source }`, `UpdateOverlay { channel,
  source }`, `OverlayOff { channel }`, `QueueOverlay { channel, source }`,
  `TakeNextOverlay { channel }`, `ConfigureOverlayTransition { channel,
  transition, duration_frames }` (cycle uses `next_overlay_transition`:
  Cut, Fade, then each motion family), `ConfigureOverlayAppearance { channel,
  position, border }` (cycles `OverlayPositionPreset` FullFrame→TL→TR→BL→BR and
  `OverlayBorderPreset` None→ThinWhite→ThickWhite), `SetOverlayOutputInclusion {
  channel, output, included: !current }` resolved from latest confirmed overlay
  (`desired_overlay`/`desired_overlay_output_included`).
- Confirmation: no prompt. Eight overlay channels in compact rows (`TAKE`,
  `TAKE OFF`, details disclosure with UPDATE/NEXT/transition/position/border/
  OUTPUTS). Row state compares desired and confirmed flags
  (`OverlayOnAir`, `OverlayTaking`, `OverlayClearing`, off `StreamOff`), and
  `OverlaysIntroHover` states confirmation is control state, not output-video
  proof. A title Take uses an overlay channel through the title workflow.
- Refusal: `ReasonNoTransition`, `ReasonNoPreviewSource`,
  `ReasonOverlayAlreadyOff`, `ReasonOverlayUpdate`, `ReasonOverlayQueueEmpty`,
  `ReasonOverlayNotTaken`, `OverlayOutputsNone`, `OverlayOutputsUnsynced`,
  `ReasonStateDisallows`,
  `intent_payload` errors for missing/unknown channels (`Cannot edit
  overlay... channel is no longer available`).
- Reconnect: overlay desired/confirmed state and queues come from snapshot;
  pending commands wait for typed result; `overlay_status`/`overlay_state_label`
  shows desired vs confirmed (`OverlayDiagLine`, `OverlayDiagState`,
  `OverlayDiagActive/Inactive/Unavailable`).
- EN/ES labels: `OverlaysIntro` `TAKE puts the Preview source on the channel;
  TAKE OFF clears it.`/Spanish in `es.rs`; `TakeKey` `TAKE`/`TOMAR`,
  `UpdateKey` `UPDATE`/`ACTUALIZAR`, `NextKey` `NEXT`/`SIGUIENTE`,
  `OverlayOffKey` `TAKE OFF`/`RETIRAR`, `OverlayOnAir` `ON AIR`/`AL AIRE`,
  `OverlayTaking` `TAKING`/`ENTRANDO`, `OverlayClearing`
  `CLEARING`/`SALIENDO`, `OverlayTransitionHover`, `OverlayPositionHover`,
  `OverlayBorderHover`, `OverlayOutputHover`.

### 3.12 Cues

- Permission: list edits/removal (`CueIntent::Set`/`Remove` → `SetCueList`/
  `RemoveCueList`) are `EditProject`, padlocked, undoable; cue control
  (`CueIntent::Control` → `CueControl`) is `Transition` plus the permission of
  every action the GO/armed chain can run: Preview actions need
  `SelectPreview`, audio gain/mute need `ControlAudio`, title text/number need
  `EditProject`, script steps need every verb in any branch. `cues.rs`
  `control_block`, `edit_block`, `list_edit_block`, `chain_block`
  (`CueReasonChainPreview`/`Audio`/`Title`) mirror `action_authority.rs`.
  List edits are blocked while a cue is waiting (`CueReasonRunning`); GO/Arm
  need a cue on standby (`CueReasonNoStandby`), arm delay valid
  (`CueReasonArmDelay`), arms conflict (`CueReasonArmed`/`NotArmed`).
- Payload: `SetCueList { list, spec, position: None }`, `RemoveCueList { list }`,
  `CueControl { list, operation }` with `CueOperation::{Standby, Go, Arm {
  in_ms, selected? }, Disarm, Back, Skip, Stop, Reset}`; `CueKey` maps to
  operations in `cues.rs::key_intent` (`Go`, `Previous`→`Back`, `Next`→`Skip`,
  `Stop`, `Reset`, `Arm`, `ArmIn`, `Disarm`). Key bindings: `G` GO
  (`ConsoleAction::CueGo`), `,`/`.` previous/next standby (character-aware
  `keymap::cue_step_key`), `Ctrl+Shift+M/D/X/E` arm/disarm/stop/reset chords.
- Confirmation: no prompt; editing a list/cue updates the project immediately
  (undoable); armed GO shows countdown/clock/frame note (`CueArmedNote`,
  `CueArmedDueNote`, `CueArmedOverdueNote`, `CueArmedFrameNote`,
  `CueArmedHover`) and the daemon clock fires it even if Studio closes;
  `CueRunBoundNote`/`CueRunBoundHover` bound preview/program/selected inputs.
- Realized state: replicated `CueRunStatus` (`standby`, `live`, `pending`,
  `played`, `fault`, `armed`, `targets`) rendered as `CueStatePlayed`,
  `CueStateNotPlayed`, `CueStateFault`, `CueWaitingNote`, `CueFaultNote`
  (localized detail via scripts fault text), `CueStandbyLabel`. The Cues panel
  and OSC both call the same `cue_key_intent`/`cue_list_key_intent`/
  `cue_at_key_intent`.
- Refusal: `ControlBlock`/`EditBlock` reasons above, `RsnNoCueOnStandby`,
  `RsnCueRunning`, `CueReasonChain*`, `RsnCueScheduled` (server typed),
  `CueReasonListsFull`, `CueReasonCuesFull`, `CueReasonActionsFull`; typed
  server refusals localized. `CueIntent` is not coalesced (ordered).
- Reconnect: cue lists and run status from snapshot; server-side waits/armed GO
  continue on the daemon clock across Studio disconnect; pending control
  commands reconcile through `consume_command_sequence`; a faulted cue's
  `CueFaultNote` carries the refused detail after snapshot.
- EN/ES labels: `CueGo` `GO`/`GO`, `CueGoHover`, `CueArm` `Arm GO`/`Armar GO`,
  `CueDisarm`, `CueStopHover`, `CueReset` `Reset`/`Reiniciar`, `CueArmIn`
  `Fire in`/`Disparar en`, `CueStatePlayed` `PLAYED`/`DISPARADO`,
  `CueStateNotPlayed` `QUEUED`/`EN COLA`, `CueStateFault` `FAULT`/`FALLO`,
  `ShortcutCueGo` etc.

### 3.13 Project shortcuts (user shortcuts)

- Permission: `SetShortcut`/`RemoveShortcut` are `EditProject` (padlocked,
  undoable); `FireShortcut` is `Transition` plus the class of every action it
  runs (`action_authority::action_classes`); `user_shortcuts::fire_block`
  additionally checks enabled, missing cue list/script and chain permissions,
  and `value_block` requires an OSC value for `AudioGain { gain: Fired }`.
  Project limit 64 shortcuts, 16 actions each, no waits (use a cue), names and
  OSC names validated (`UserShortcutReason*` keys such as
  `UserShortcutReasonNoActions`, `UserShortcutReasonTooManyActions`,
  `UserShortcutReasonWaits`, `UserShortcutReasonNoList`,
  `UserShortcutReasonNoScript`, `UserShortcutReasonReserved`,
  `UserShortcutReasonKeyTaken`, `UserShortcutReasonOsc`,
  `UserShortcutReasonOscTaken`, `UserShortcutReasonInvalid`,
  `UserShortcutReasonLimit`). A shortcut key cannot take a fixed console key or
  the active profile's keys (`RESERVED_KEYS`, updated with profile).
- Payload: `SetShortcut { shortcut, spec, position: None }`,
  `RemoveShortcut { shortcut }`, `FireShortcut { shortcut, targets, value }`
  (`ShortcutIntent::Set`/`Remove`/`Fire`). `targets` carries the console's
  selected input; `value` is `FireValue` from OSC. Actions include Preview,
  Take, Overlay on/off, Title on/off, Fade to Black, Record, Stream, Media/Page/
  Clock, AudioGain/Mute, TitleText/Number, Wait/Delay, RunScript, Cue operation
  or Script action (`ShortcutSpec`).
- Confirmation: no prompt; editor requires a valid draft and checks
  key/OSC collisions before Save (`save_block`, `action_block`); firing from a
  key requires no dialog/menu/keyboard-owning panel/text field and no key
  repeat, answers whole console/panel/popout; a blocked fire is announced in a
  toast (`fire_block`); OSC fire that cannot pass gates increments
  `osc_rejected`.
- Realized state: replicated `shortcut_state`/`shortcut_changed`/
  `shortcut_removed` list; `shortcut_fired` carries desired state afterwards as
  cue-run effects (`ShortcutFireUpdate`, `ShortcutFireReport.last_shortcut_fire`);
  keys are project data carried with the show.
- Reconnect: project shortcuts reload from snapshot; pending set/remove/fire
  reconciled by worker; OSC `/freemix/user/<name>` fires only when the current
  snapshot has the shortcut and gates pass, otherwise rejected/noticed.
- EN/ES labels: `InputShortcutAction` `Create shortcut…`/`Crear atajo…`,
  `InputShortcutHover`, `Shortcut…` reference entries, `UserShortcutReason*`
  Spanish entries in `es.rs` (e.g. `UserShortcutReasonKeyTaken`,
  `UserShortcutReasonOscTaken`).

## 4. Keyboard profiles, MIDI, HID and OSC ingress

### 4.1 Keyboard profiles (`console_keymap.rs`, `keymap.rs`, `key_profiles_ui.rs`)

- Built-ins: `BuiltinProfile::FreeMix` (default) and `BuiltinProfile::Vmix`
  (`vMix style`). `FreeMix` binds `1`–`8` Preview, `C` Cut, `F` Fade, `B` Fade
  to Black, `F5`–`F8` favourites, `G` Cue GO, `Shift+Left/Right` slide prev/next,
  `I`/`O`/`E` replay mark in/out/capture, `K` replay play/pause, arrows step,
  `J`/`L` shuttle. `Vmix` binds `1`–`9` Preview, `Ctrl+1`–`9` Take (Preview
  then Cut), `Alt+1`–`9` QuickPlay (Preview then Fade), `Space` Cut, `Enter`
  Fade, `Ctrl+B` FTB, `Ctrl+F1`–`F4` favourites, `F9`–`F12` overlay toggles,
  `I`/`O`/`E` replay marks, plus the same cue/slide/replay bindings.
- Custom profiles: up to `MAX_CUSTOM_PROFILES = 8`, each a copy of a built-in
  with a name up to 48 UTF-8 bytes; `ConsoleAction` covers Preview/Take/
  QuickPlay 1–9, Cut/Fade/FadeToBlack, favourites 1–4, overlays 1–4, CueGo,
  SlideNext/Previous, replay mark/transport/live/angle/speed A and B. At most
  one key per action and one action per key (`KeyRefusal::Taken`); fixed console
  keys cannot be bound (`KeyRefusal::Fixed`: help `?`/F1, preferences `Ctrl+,`,
  scale keys, undo/redo, T-bar `T`/`PgUp`/`PgDn`/`End`/`Esc`, `,`/`.`, Tab, and
  window/output chords). `Space`/`Enter` press a focused control while focus is
  held, otherwise reach the profile action. Profile windows block console keys
  while open.
- Persistence and transport: preferences lines `keymap.profile = freemix | vmix
  | custom.<n>`, `keymap.custom.<n>.name`, `.base`, `.action = key | none`;
  `.fmkeys` export/import encodes name/base/changed actions only. Profiles are
  local console preferences and never sent to the daemon. Refusals:
  `KeyProfilesFixed`, `KeyProfilesTaken`, `KeyProfilesUnsupported`,
  `KeyProfilesReasonBuiltin`, `KeyProfilesReasonFull`,
  `KeyProfilesReasonUnchanged`, `KeyProfilesImportInvalid`,
  `KeyProfilesFileFailed`.
- Gating/shortcuts: every action goes through `console_action_intents` with the
  preview/transition availability, shared `transition_duration_frames` /
  `fade_to_black_duration_frames`, and panel-equivalent cue/overlay/replay
  gates; the reference modal (`STUDIO_SHORTCUTS`) lists 45 entries in
  Switching/Transitions/Editing/Input bank/Cues/Output/Windows/Console groups
  and marks `KeysActive`/`KeysInactive`; `Help › Keyboard shortcuts` is `?`/F1
  in any connection state unless a text field/dialog owns keys. EN/ES:
  `KeyProfileFreeMix`/`KeyProfileVmix`, `PrefsKeyProfile`, `KeyProfilesTitle`,
  `KeyProfilesPress`, `ShortcutPreferences`, `KeysActive`, and Spanish
  key-name rendering (`locale.keys`: `Ctrl+Mayús+…`, `Fin`, `Intro`).

### 4.2 MIDI, HID and OSC ingress

| Ingress | Transport / discovery | Triggers and bindings | Gating, payload, feedback | Failure / limits / labels |
|---|---|---|---|---|
| MIDI (`midi.rs`, `native.rs::drain_midi`, `midi_bindings.rs`) | Linux: ALSA raw MIDI ports under `/dev/snd` (scanned once a second); macOS/Windows: `CoreMIDI`/`WinMM` through `midir`. `MidiReader` queue 1024 events; `MIDI_EVENTS_PER_FRAME = 256` drained per UI frame. | Note on/off, CC, NRPN and RPN (`NoteParser`); `MidiTrigger { kind, channel 1..16, number }`; press = note velocity > 0 or controller crossing to ≥64 from below, re-armed on release. Bindings saved as `keymap.midi.<kind>.<channel>.<number> = <ConsoleAction token>` and `keymap.midi.value.<trigger> = monitor_level`; max `MAX_MIDI_BINDINGS = 64`; learn in Key profiles window. | `StudioShell::receive_midi` maps bound trigger to `console_action` (same gates/actions as keys); value binding maps 0–127 to MonitorLevel (`-96000 + value*120000/127` millidB, preserving mute) as `AudioMixer(SetMonitorLevel)`. `midi_feedback` sends 127/0 lamps for actions with visible state (`action_led`: Preview, Take/QuickPlay, FTB, Overlay, Replay play/shuttle/live/angle/speed) and value position for MonitorLevel. | No authentication/local only; no global MIDI action beyond `ConsoleAction`; only continuous target is `MonitorLevel`; binding lines are console preferences, not project data; `.fmkeys` excludes them. Trigger labels `MidiNote` (`Nota {number} · canal {channel}`), `MidiControl`, `MidiNrpn`, `MidiRpn`. |
| HID (`hid.rs`, `native.rs::drain_hid`, `hid_bindings.rs`) | Linux only: `/dev/input/event*` devices whose sysfs name matches `X-keys`, `XK-` or `xkeys`; scanned once a second, per-panel threads. Other platforms read no panels and report none. `HidReader` queue 1024; drained 256 per frame. | `HidTrigger { device, code }` (device name ≤128 bytes, Linux `EV_KEY` code); press/release edge detection with held set; bindings `keymap.hid.<len>:<device>.<code> = <ConsoleAction token>`, max `MAX_HID_BINDINGS = 64`; learn in Key profiles window. | `StudioShell::receive_hid` maps presses through the same `console_action` gates as keys/MIDI; no feedback output to HID devices. | Linux-only, heuristic X-keys detection; no HID LED/output; bindings console-local and excluded from `.fmkeys`; trigger text `HidTriggerText` (`{device} · key {code}`/`{device} · tecla {code}`). |
| OSC (`osc.rs`, `native.rs::drain_osc`, `external_intent`) | Opt-in with `--osc-listen <loopback address:nonzero port>`; UDP listener binds loopback only (`validate_listen_address`); `OSC_ACTIONS_PER_FRAME = 8`; malformed/overflow/rejected counters. | Address routes: `/freemix/switcher/preview/<n>`, `/cut`, `/fade`, `/alpha-fade`, `/slide`, `/zoom`, `/wipe`; `/freemix/switcher/ftb/black` or `/live`; `/freemix/switcher/manual/start/<kind>`, `/position` (`i` 0..10000), `/commit`, `/cancel`; `/freemix/cue/...` and `/freemix/cue/list/<n>[/cue/<m>]/<key>`; `/freemix/page/<input>/<next/previous/first/last/goto/<page>>`; `/freemix/user/<name>` with optional selected input `i` and/or value `f` 0..1. | Switching/transition/manual/FTB actions pass `external_intent` with the same `ControlGate`/FTB/manual gates and shell durations; cue routes use `cue_key_intent`/`cue_list_key_intent`/`cue_at_key_intent`; user routes use `user_shortcut_osc_intent` (selected input replaces target selection via `StudioIntent::with_selected_input`); page routes use `osc_input` bank position. Un-authorised or malformed actions increment `osc_rejected`. | Loopback-only, opt-in, unauthenticated local UDP; no mixer/recording/stream/title/overlay direct routes (use `/freemix/user/<name>` shortcuts for cue actions); `osc_notice`/`external_notice` strings are hardcoded English (`OSC listener stopped`, `OSC receive errors=…`, `OSC malformed=…`) and not in `Msg`; listener latch clears on worker exit; `OscReceiver` drop stops thread. |

## 5. Localization contract (EN/ES)

- Every UI string has a typed `Msg` key in `i18n/messages.rs` with compiled-in
  English; Spanish lives in `i18n/es.rs`. `i18n/tests.rs` rejects missing or
  duplicate keys, mismatched argument names and plural-shape differences; a
  missing Spanish key falls back to English at runtime. `Language::ALL` is
  `[English, Spanish]`, and `tests/hover_audit.rs::every_shipped_language_is_audited`
  asserts that set.
- `Locale` owns number/percentage/dB/byte/time formatting and keyboard names;
  the language is local (`--lang`, saved `studio.conf`, environment, default
  English; `args.rs`) and never crosses the wire. `Locale::tr` translates exact
  catalog-English lines; `l10n::host_message` splits `; ` joined host errors
  and translates catalog lines; server `RefusalReason` and `OutputFailureCode`
  have typed localizers.
- Representative EN/ES labels:

| Workflow | `Msg` key | English | Español |
|---|---|---|---|
| Tally | `TallyPreview` / `TallyProgram` | `PREVIEW` / `PROGRAM` | `PREVIO` / `PROGRAMA` |
| Switching | `CutKey` / `FadeKey` | `CUT` / `FADE` | `CORTE` / `FUNDIDO` |
| Wipe | `WipeKey` | `WIPE` | `CORTINA` |
| Favourites | `FavoritesLabel` / `MoreTransitionsKey` | `FAVOURITES` / `MORE` | `FAVORITAS` / `MÁS` |
| Fade to Black | `FadeToBlack` / `FtbOnKey` | `Fade to black` / `FTB  ON` | `Fundido a negro` / `FTB  ACTIVO` |
| FTB status | `FtbProgramLive` / `FtbProgramBlack` | `PROGRAM LIVE` / `PROGRAM BLACK` | `PROGRAMA EN VIVO` / `PROGRAMA EN NEGRO` |
| Manual T-bar | `CommitKey` / `CancelKey` | `COMMIT` / `CANCEL` | `COMPLETAR` / `CANCELAR` |
| Mixer | `MeterLegend` / `MetersUnavailable` | `RMS · PEAK HOLD · CLIP` / `METERS UNAVAILABLE` | `RMS · RETENCIÓN · CLIP` / `MEDIDORES NO DISPONIBLES` |
| Mixer clips | `ResetClips` | `RESET CLIP` / `RESET {count} CLIPS` | `BORRAR CLIP` / `BORRAR {count} CLIPS` |
| Recording | `StartRecorder` / `StopRecorder` | `Start recorder {slot}` / `Stop recorder {slot}` | `Iniciar grabador {slot}` / `Detener grabador {slot}` |
| Streaming | `StreamNotLive` / `StreamOff` | `NOT LIVE` / `OFF` | `NO EN VIVO` / `APAGADO` |
| Stream remove | `StreamRemoveQuestion` | `Remove "{name}" ({url})?` | `¿Quitar «{name}» ({url})?` |
| Inputs | `AddInput` / `RemoveInput` | `Add input` / `Remove input` | `Añadir entrada` / `Quitar entrada` |
| Input remove | `RemoveKey` | `REMOVE` | `QUITAR` |
| Overlays | `TakeKey` / `OverlayOffKey` | `TAKE` / `TAKE OFF` | `TOMAR` / `RETIRAR` |
| Overlay state | `OverlayOnAir` / `OverlayClearing` | `ON AIR` / `CLEARING` | `AL AIRE` / `SALIENDO` |
| Titles | `TitleOpTake` / `TitleOpUpdate` / `TitleOpOffAir` | `Take` / `Update live` / `Off air` | `Tomar` / `Actualizar en vivo` / `Retirar del aire` |
| Title conflict | `TitleConflict` / `TitleRebase` | `CONFLICT` / `Rebase` | `CONFLICTO` / `Rebasar` |
| Cues | `CueGo` / `CueArm` | `GO` / `Arm GO` | `GO` / `Armar GO` |
| Cue state | `CueStatePlayed` / `CueStateFault` | `PLAYED` / `FAULT` | `DISPARADO` / `FALLO` |
| Keyboard profiles | `KeyProfilesTitle` / `KeyProfileVmix` | `Key profiles` / `vMix style` | `Perfiles de teclas` / `Estilo vMix` |
| Profile capture | `KeyProfilesPress` | `Press a key… (Esc cancels)` | `Pulsa una tecla… (Esc cancela)` |
| Permissions | `ReasonNoTransition` | `this session lacks the transition permission` | `esta sesión no tiene el permiso transition` |

## 6. Evidence: hover audit and screenshots

### 6.1 Hover audit (`crates/ui/fm-ui-egui/src/hover_audit.rs`)

- **Method:** passes render the real `StudioShell` headlessly (1920x1080), set
  `egui::Memory::set_everything_is_visible` and
  `style.debug.show_interactive_widgets`, then read `Viewport` `WidgetRects`
  and recorded `WidgetInfo` labels for every interactive widget (excluding
  egui container chrome by id suffixes and the colour-picker popup). Tooltip
  areas on layer `(Order::Tooltip, owner)` supply the hover text.
- **Rules enforced:** every interactive control has a tooltip; a disabled
  control's tooltip contains the localized `Unavailable: …` line plus its
  action (unless the action would repeat); help has at most `MAX_HELP_LINES = 4`
  non-unavailable lines and no duplicate lines; in Spanish no line remains the
  English text of a catalog message (`locale.tr(line) != line`); every
  single-key console shortcut is named as `[key]` on a control performing it;
  both SYNC keys name their localized state; every window/output chord appears
  in a tooltip; fixture richness asserts `controls > 500`.
- **Scenes/coverage:** `hover_audit::scenes` runs console scenes over
  `model()`/`model_with` fixtures (`Variant` manual/locked/black/playing/
  transitioning), including operator tabs (`overlays`, `stingers`, `titles`,
  `playlist`, `media`, `cues`), dialogs (add input all kinds, remove confirm,
  key profiles, shortcuts, project switch, stream add/edit/remove, replay
  delete/export, etc.), the mixer strip labels/pan/groups/monitor/FX, fade-to-
  black outputs, fullscreen outputs, viewer role, disconnected, notices,
  narrow streams, dock/maximized/popouts. Separate checks (hidden public entry
  points, called by `tests/hover_audit.rs` in English and Spanish):
  `check`, `check_capture` (camera/capture form and SIGNAL LOST/LIVE badges),
  `check_stills` (image and slideshow), `check_system_audio`,
  `check_monitor_output`, `check_screen_capture`, and standalone
  `check_timeline` and `check_color_panel` (with their own required help).
- **Review tooling:** `FM_HOVER_AUDIT_DUMP=<dir>` writes audited control lists
  per audit/language; `FM_SCENE_RENDER_DIR=<dir> FM_SCENE_RENDER=<words> cargo
  test -p fm-ui-egui --lib render_scenes_for_review -- --ignored` renders
  matching console scenes to PNG at 1920x1080 and 1280x720 in English and
  Spanish through `offscreen.rs` (`Canvas`, `Textures`, `encode_png`).

### 6.2 Screenshots

- `docs/progress/README.md` is the curated screenshot index (with the
  simulated-meter-feed caveat, protocol/badge captions, layout, layout restore,
  Spanish/high-contrast, streams, titles, playlist, cues, menus, etc.) and
  `docs/progress/*.png` are the captured files. The index documents captures
  spanning Protocol 2.41 through 2.67 (first sentence) and later rounds; it
  distinguishes simulated-mode `SIMULATED`/`STALE` frames, synthetic meter feed
  (not daemon audio), and native `ENCODED PREVIEW … CPU readback` frames.
- Ignored screenshot-writing tests: `write_scene_designer_screenshot`,
  `write_animation_curve_editor_screenshot`, `write_color_panel_screenshot`
  (write `docs/progress/studio-scene-designer.png`,
  `animation-curve-editor.png`, `color-panel.png`), plus `render_scenes_for_review`
  and workspace review tests (`workspace/tests.rs` ignored render tests).
  Screenshot captures are manual/ignored, not a CI-enforced pixel baseline.

## 7. Shared fixtures and event sequences for both renderers

The current tree has one renderer (egui) and a future Rune shell is not yet in
the workspace; the shared contract is the toolkit-free model layer. Any Rune
renderer must consume the same `ClientModel` snapshots/event sequences, resolve
the same `StudioIntent`/`ExternalStudioAction` through the shared model types,
and produce identical `CommandPayload`s via `fm_ui_model`/`studio_intent_payload`.

- **`fm-ui-model` switching fixture** (`src/tests.rs`,
  `switching_fixture_is_identical_across_saturation_stale_denial_disconnect_and_resume`):
  `snapshot(project_id = 10, revision = 1)` with inputs 1 Camera, 2 Slides,
  3 Guest, Program 1, Preview 2, two outputs, two audio strips, overlays, and
  default audio/mixer state. Sequence: enqueue `SelectPreview(3)`, `Cut`,
  `Fade(25)` in a capacity-2 `PendingQueue` (third rejected — saturation
  count 1, no coalescing); track command `preview-3` with optimistic
  `DesiredPreview(3)`; accept at revision 2; apply `desired` event to revision
  2; refuse stale snapshot revision 1 without changing state; deny
  `SelectPreview` via `SessionPermissions { select_preview: false }`; backoff
  `ControlGate` returns `NotReady`; track/accept `cut-3` at revision 3 and
  resume snapshot revision 3, asserting reconciled pending command and final
  desired/realized state. The test asserts two runs produce identical tuples.
- **`fm-ui-model` Fade-to-Black/manual fixture** (`src/tests.rs`,
  `fade_to_black_and_manual_t_bar_fixture_is_deterministic`): same revision-1
  snapshot; capacity-1 FTB queue saturates on second ordered command; manual
  queue capacity 3 proves adjacent `SetPosition(1000)`/`SetPosition(2500)`
  coalesce while Start/Commit stay separate; denial/disconnect/manual-in-flight/
  timed-in-flight refusals; a revision-2 desired-FTB event flips target so
  Toggle resolves from latest state; two runs equal.
- **Worker payload/fixture coverage:** `apps/freemix-studio/tests/studio.rs`
  has `studio_intent_payload` assertions for many intent families and fake
  daemon `serve_snapshot_then_resume` / reconnect tests (display inventory,
  capture devices); `tbar_consistency.rs` drives lever, console keys,
  `external_intent` (OSC), and protocol API over the same 14-step script
  (`Start`, step up/up/up/back/up/up, `Commit`, hold; `Start`, up/up, `Cancel`,
  hold) through an in-process `ControlService` and compares commands and
  rendered frames.
- **`fm-ui-model` mixer fixture** (`src/mixer.rs` tests): `fixture_view` /
  `view_with` plus `connection_view_and_permissions_map_to_typed_refusals`,
  `resolve_gates_every_mixer_intent_and_refuses_invalid_values`,
  `payloads_map_exactly_for_every_mixer_intent`,
  `raw_operations_normalize_into_typed_mixer_intents`,
  `coalescing_merges_only_replaceable_values_and_never_crosses_boundaries`, and
  `pending_queue_preserves_order_and_boundaries_deterministically` (a single
  replayable `PendingQueue` trace mixing strip updates, labels, group levels,
  monitor and aux levels, DSP gestures, boundary-preserving ordered intents;
  two runs give identical payloads/refusals).
- **Hover/visual fixture:** `hover_audit::model_with` supplies a rich show
  (cameras, title, outputs, stream targets, stingers, overlays, playlist,
  scoreboard/crawl, cue/scripts/shortcuts, mixer, lifecycle) and `scenes`
  renders it in every configured variant; `hover_audit` tests cover English and
  Spanish. This is currently egui-only.
- **Gap for parallel renderers:** only `switching`, `fade_to_black`,
  `manual_transition`, `command_queue`, `meter_ballistics` and some model types
  (`title_editor`, `input_lifecycle`, etc.) are toolkit-free; the remaining
  workflows have no shared reducer/fixture equivalent yet (see below). A Rune
  renderer must add equivalent `fm-ui-model` slices and reuse these fixture
  event sequences before its behavior can be compared with egui.

## 8. Current failures and gaps

Separated from the contract above; these are source-level limitations and
inconsistencies found in this tree, not promises already met.

1. **Shared slices cover switching, Fade-to-Black/manual T-bar, mixer, output,
   monitor, input, overlay, playback, title, cue, script and device-binding
   workflows; no Rune renderer exists.** `fm-ui-model` owns `switching.rs`,
   `fade_to_black.rs`, `manual_transition.rs`, `mixer.rs`, `output_workflow.rs`,
   `monitor_frames.rs`, `input_workflow.rs`, `overlay_workflow.rs`,
   `playback_workflow.rs`, `title_workflow.rs`, `cue_workflow.rs`,
   `script_workflow.rs` and `device_workflow.rs` (plus queue/ballistics and
   supporting model types). egui re-exports the shared types and delegates
   gating, validation, payload adaptation and draft/state helpers to these
   modules: input bank/catalogue/lifecycle and capture forms; overlay channels;
   media transport, settings, paged documents, media lists and playlists; title
   rows/previews/cursors/scoreboard/crawl/exposure/animation; cue lists and
   scripts; MIDI/HID bindings and console keymap/profile lookup; shortcut
   save/fire/value/key-reservation guards; MIDI feedback lamps, monitor value
   mapping and console-action/external-action resolution; mixer/strip FX and
   secondary mixes; recording/stream forms and roster/pending projection; and
   monitor upload/classification (`monitor_frames`). The worker delegates
   payload resolution and adjacent-coalescing policy for switching, Fade to
   Black/manual T-bar, mixer, output, input, overlay, playback, title, cue and
   script intents; the studio OSC decoder delegates to
   `device_workflow::decode_osc`, and native MIDI feedback diffing and OSC
   selected-input resolution use the model tracker/selection helpers. Direct
   glue remains for OS MIDI/HID scanning and byte encoding, keyboard/OSC
   drawing and selection binding, profile preference formatting and all
   evidence hooks in `fm-ui-egui`/`freemix-studio`. No `rune` dependency or
   opt-in view exists, and both dependency-tree tests forbid `rune` in
   `fm-ui-model` and `freemixd`; "identical snapshots and event sequences for
   both renderers" is therefore only testable today at the model/worker level,
   not between two actual renderers.
2. **Audio permission classification disagrees across docs, authority, UI and
   the new mixer slice.** `fm-protocol/src/audio_mixer.rs` labels strip labels/
   groups/group parent/solo mode/monitor device/strip DSP as "project edit",
   but `fm-control/src/lib.rs::command_class` maps all `AudioMixer(_)` and
   `SetInputAudioStrip` to `ControlAudio` (journal channel `project` for
   non-live edits only affects journaling, not authorization). The egui strip
   grid gates labels/groups with `can_control_audio`, while the bus mixer
   window (`mixer.rs::draw_bus_mixer_contents`) gates aux names/devices/OMT/DSP
   and output bus/mix-minus with `can_edit_project`. `fm-ui-model/src/mixer.rs`
   mirrors both sides (`MixerAvailability.audio`/`project_edit`,
   `MixerIntent::permission` returns `EditProject` for those bus-window
   operations despite its doc comment saying all mixer commands are authorized
   by `control_audio`). A Graphics session can enable bus edits the daemon
   refuses with `permission_denied`, while an Audio session sees them disabled
   although the daemon would accept them.
3. **Stinger setup classification is overstated in progress notes.** The
   protocol authority classifies `ConfigureStinger`/`RemoveStinger` as
   `Transition`, and `stinger_config.rs` gates slot setup with transition
   permission plus the project padlock (not `edit_project`), while
   `docs/progress/README.md` describes slot setup as a project edit. Behavior is
   consistent with the authority but not with that wording.
4. **Some host/OSC/worker strings bypass the EN/ES catalog.**
   `toasts::localize_notice` only rewords `Queued N command(s) in operator
   FIFO`; `native.rs::osc_notice` emits hardcoded English (`OSC listener
   stopped`, `OSC receive errors=…`, `OSC malformed=…`); `worker.rs`/native
   diagnostics (`Input no longer exists`, `Project state is not synchronized`,
   `Studio worker panicked`, deferred queue/terminal-uncertainty sentences,
   `project_switch_refusal` code/message) are not `Msg` keys and appear
   unchanged in the Spanish console when they reach `StudioUiState.error`/notice.
   Known catalog-English host lines (connection errors via `l10n::host_message`)
   and typed server refusals/output failures are localized.
5. **Ingress is local and platform-limited.**
   OSC is opt-in loopback UDP with no authentication and only the fixed routes
   listed in 4.2 (no direct mixer/recording/stream/title/overlay routes);
   malformed/ungated OSC actions are counted in a raw English notice. HID is
   Linux-only and recognizes X-keys-style names heuristically; it has no output
   feedback. MIDI is read on all three platforms but continuous value binding
   supports only `MidiValueTarget::MonitorLevel`; MIDI action feedback supports
   only the actions in `action_led`. Keyboard profiles, MIDI and HID bindings
   are console preferences (`studio.conf`), excluded from `.fmkeys` (which
   carries key-profile lines only), and never replicated to other consoles.
6. **Hover audit and screenshot evidence cover only egui and are not a CI
   visual baseline.** `hover_audit.rs` relies on egui's debug `WidgetInfo`
   (`show_interactive_widgets`), audits only the egui shell/panels/standalone
   tools, excludes egui colour-picker popup widgets, caps help at four lines,
   and checks Spanish by detecting lines equal to English catalog entries (raw
   daemon/English text outside the catalog can pass as untranslated if it does
   not equal an English catalog line). Review screenshot rendering is behind
   `#[ignore = "writes review screenshots"]`/env vars and the black-box
   screenshot writer tests are ignored; `docs/progress` captures span older
   protocol rounds (README notes 2.41–2.67 plus later additions) and simulated
   or synthetic meter feeds rather than current native captures. There is no
   Rune hover audit or automated pixel diff.
7. **No additional shared renderer fixtures for the remaining workflows.**
   Switching, Fade-to-Black/manual T-bar, mixer, output_workflow,
   monitor_frames, input_workflow, overlay_workflow, playback_workflow,
   title_workflow, cue_workflow, script_workflow and device_workflow have
   deterministic headless model tests in `fm-ui-model`; hover audit and the
   remaining surface glue (shortcut/OSC drawing and selection binding, OS
   MIDI/HID scanning and byte encoding, preferences/profiles, bundle/project
   operations, secondary mixes) still have panel/unit tests in
   `fm-ui-egui`/`studio.rs` but no shared toolkit-free fixture command/event
   trace for a second renderer to replay.
8. **Native daemon refuses alias inputs at startup.** `InputKind::MixFeed`
   now resolves to a silent retained placeholder so its audio strip and native
   feed scene start; `InputKind::Alias` still fails
   `apps/freemixd/src/native_sources.rs` resolution with
   `native alias input <id> is not yet realized` because the native audio
   route does not follow alias targets. `InputKind::Color` remains refused
   until a configured RGBA value exists.

9. **Known verification notes carried by the roadmap.** The 2026-12-17 roadmap
   verification entry records that the native `native_capture` native-media
   suite needs a host capture/GPU fixture unavailable in that sandbox; per-host
   evidence records and a CI job for designated parity commands remain open.
   No test suite was re-run during this documentation capture.
