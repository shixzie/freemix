//! Pure recording and streaming output workflow state.
//!
//! This module owns the toolkit-free recording and stream actions, stream
//! target configuration/removal intents, session gates, typed refusals,
//! availability, exact protocol payload mapping and coalescing policy shared
//! by the current egui shell and the upcoming Rune shell. It never reads a
//! window, draws a widget or dispatches a command: callers reduce the
//! replicated view plus pending-command state, resolve an accepted intent and
//! convert it into its protocol payload.
//!
//! Every recording and streaming output command is an ordered operator
//! command in the current baseline: the worker has no coalescing arm for any
//! of them, so adjacent recorder, stream, group or destination edits are
//! never merged. The policy lives here so both renderers and the worker queue
//! agree; a future latest-wins rule must be introduced explicitly rather
//! than silently changing the command stream.

use core::num::NonZeroU128;
use std::collections::BTreeSet;

use fm_protocol::{
    CommandPayload, CueListStatus, MAX_STREAM_TARGET_ENDPOINT_BYTES, MAX_STREAM_TARGETS,
    RecorderRealizedState, SecretEdit, StreamTargetConfig, StreamTargetEntry, StreamTargetProtocol,
    WireCueAction, WireOutputId, WireRecorderSlot, WireStreamTargetId, srt_passphrase_is_valid,
    stream_key_is_valid,
};

use crate::i18n::{Locale, Msg};
use crate::switching::{
    ControlGate, ControlPermission, Refusal, SessionPermissions, StudioConnectionStatus,
};
use crate::{ClientView, RECORDER_SLOT_COUNT, StreamStatus};

/// Shortest stream key the authority accepts, matching the destination form.
const MIN_STREAM_KEY_BYTES: usize = 4;
/// The redaction marker the codec refuses as a literal key.
const REDACTED_KEY: &str = "***";

/// Recording operator actions emitted by the compact recording panel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordingAction {
    /// Starts the addressed configured program recorder.
    Start(WireRecorderSlot),
    /// Stops the addressed configured program recorder.
    Stop(WireRecorderSlot),
}

impl RecordingAction {
    /// The recorder slot this action addresses.
    #[must_use]
    pub const fn recorder(self) -> WireRecorderSlot {
        match self {
            Self::Start(recorder) | Self::Stop(recorder) => recorder,
        }
    }

    /// Whether this action starts (`true`) or stops the addressed recorder.
    #[must_use]
    pub const fn starts(self) -> bool {
        matches!(self, Self::Start(_))
    }

    /// The zero-based slot index in the fixed recorder roster.
    #[must_use]
    pub const fn slot_index(self) -> usize {
        self.recorder().get() as usize - 1
    }

    /// The session permission this action needs.
    #[must_use]
    pub const fn permission(self) -> ControlPermission {
        ControlPermission::Transition
    }

    /// Whether this action is an ordered command that must never be
    /// coalesced away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        true
    }

    /// The exact protocol payload for this accepted action.
    #[must_use]
    pub fn command_payload(self) -> CommandPayload {
        match self {
            Self::Start(recorder) => CommandPayload::RecordStart { recorder },
            Self::Stop(recorder) => CommandPayload::RecordStop { recorder },
        }
    }
}

/// Replicated and pending state of one recorder slot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RecorderSlotState {
    /// The authoritative engine-owned desired flag.
    pub desired_active: bool,
    /// Whether an earlier recording command for this slot is unresolved.
    pub pending: bool,
    /// The latest lossy realized recorder status, when one arrived.
    pub realized: Option<RecorderRealizedState>,
}

impl RecorderSlotState {
    /// Builds one slot state.
    #[must_use]
    pub const fn new(
        desired_active: bool,
        pending: bool,
        realized: Option<RecorderRealizedState>,
    ) -> Self {
        Self {
            desired_active,
            pending,
            realized,
        }
    }

    /// Whether the daemon reports this slot with no recording output
    /// configured.
    #[must_use]
    pub const fn unconfigured(self) -> bool {
        matches!(self.realized, Some(RecorderRealizedState::Unavailable))
    }

    /// Whether the daemon reports the last start or running segment failed.
    #[must_use]
    pub const fn failed(self) -> bool {
        matches!(self.realized, Some(RecorderRealizedState::Failed))
    }

    /// Whether the daemon reports this slot opening its segment.
    #[must_use]
    pub const fn starting(self) -> bool {
        matches!(self.realized, Some(RecorderRealizedState::Starting))
    }

    /// Whether the daemon reports this slot writing a segment.
    #[must_use]
    pub const fn recording(self) -> bool {
        matches!(self.realized, Some(RecorderRealizedState::Recording))
    }
}

/// The fixed two-slot recorder roster reduced for output controls.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RecordingState {
    /// Slot 1 first, slot 2 second.
    pub slots: [RecorderSlotState; RECORDER_SLOT_COUNT],
}

impl RecordingState {
    /// Builds the roster from both slot states.
    #[must_use]
    pub const fn new(slots: [RecorderSlotState; RECORDER_SLOT_COUNT]) -> Self {
        Self { slots }
    }

    /// Projects the replicated view's desired flags with the UI's pending and
    /// realized slot status.
    #[must_use]
    pub fn from_view(
        view: &ClientView,
        pending: [bool; RECORDER_SLOT_COUNT],
        realized: [Option<RecorderRealizedState>; RECORDER_SLOT_COUNT],
    ) -> Self {
        let desired = recording_desired_slots(view);
        Self {
            slots: core::array::from_fn(|index| RecorderSlotState {
                desired_active: desired[index],
                pending: pending[index],
                realized: realized[index],
            }),
        }
    }

    /// The state of the addressed slot; validated [`WireRecorderSlot`]s are
    /// always in the fixed two-slot roster.
    #[must_use]
    pub const fn slot(&self, recorder: WireRecorderSlot) -> RecorderSlotState {
        self.slots[recorder.get() as usize - 1]
    }
}

/// Projects the replicated two-slot recording roster into the fixed per-slot
/// desired flags the UI renders, in slot order.
#[must_use]
pub fn recording_desired_slots(view: &ClientView) -> [bool; RECORDER_SLOT_COUNT] {
    core::array::from_fn(|index| {
        u8::try_from(index + 1)
            .ok()
            .and_then(WireRecorderSlot::new)
            .is_some_and(|recorder| view.recording_desired(recorder))
    })
}

/// A toolkit-free stream operator action emitted by Streams rows and menus.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamAction {
    /// Starts the addressed configured stream target.
    Start(WireStreamTargetId),
    /// Stops the addressed configured stream target.
    Stop(WireStreamTargetId),
    /// Reconnects the addressed desired-running target now (Protocol 2.52).
    Retry(WireStreamTargetId),
}

impl StreamAction {
    /// The stream target this action addresses.
    #[must_use]
    pub const fn target(self) -> WireStreamTargetId {
        match self {
            Self::Start(target) | Self::Stop(target) | Self::Retry(target) => target,
        }
    }

    /// Whether this action starts (`true`) the addressed target.
    #[must_use]
    pub const fn starts(self) -> bool {
        matches!(self, Self::Start(_))
    }

    /// The session permission this action needs.
    #[must_use]
    pub const fn permission(self) -> ControlPermission {
        ControlPermission::Transition
    }

    /// Whether this action is an ordered command that must never be
    /// coalesced away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        true
    }

    /// The single Start/Stop action offered for one roster entry: Stop while
    /// the authoritative desired flag is running, otherwise Start.
    #[must_use]
    pub const fn for_stream(stream: &StreamStatus) -> Self {
        let target = WireStreamTargetId::new(stream.target);
        if stream.desired_running {
            Self::Stop(target)
        } else {
            Self::Start(target)
        }
    }

    /// The exact protocol payload for this accepted action.
    #[must_use]
    pub fn command_payload(self) -> CommandPayload {
        match self {
            Self::Start(target) => CommandPayload::StreamStart { target },
            Self::Stop(target) => CommandPayload::StreamStop { target },
            Self::Retry(target) => CommandPayload::StreamRetry { target },
        }
    }
}

/// Starts or stops every configured destination at once (Protocol 2.52).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamGroupAction {
    StartAll,
    StopAll,
}

impl StreamGroupAction {
    /// The session permission this action needs.
    #[must_use]
    pub const fn permission(self) -> ControlPermission {
        ControlPermission::Transition
    }

    /// Whether this action is an ordered command that must never be
    /// coalesced away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        true
    }

    /// The exact protocol payload for this accepted action.
    #[must_use]
    pub fn command_payload(self) -> CommandPayload {
        match self {
            Self::StartAll => CommandPayload::StreamStartAll,
            Self::StopAll => CommandPayload::StreamStopAll,
        }
    }
}

/// Pending stream command state plus cue-list target usage not present in the
/// replicated view.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StreamWorkflowState {
    /// Targets with an unresolved stream or destination command.
    pub pending_targets: Vec<WireStreamTargetId>,
    /// Whether an unresolved Start all or Stop all command exists.
    pub group_pending: bool,
    /// Targets a cue list starts or stops; removal is refused while present.
    pub cue_targets: Vec<WireStreamTargetId>,
}

impl StreamWorkflowState {
    /// Builds the pending and cue-usage snapshot.
    #[must_use]
    pub const fn new(
        pending_targets: Vec<WireStreamTargetId>,
        group_pending: bool,
        cue_targets: Vec<WireStreamTargetId>,
    ) -> Self {
        Self {
            pending_targets,
            group_pending,
            cue_targets,
        }
    }

    /// Whether an unresolved stream command addresses `target`.
    #[must_use]
    pub fn is_pending(&self, target: WireStreamTargetId) -> bool {
        self.pending_targets.contains(&target)
    }

    /// Whether a cue list starts or stops `target`.
    #[must_use]
    pub fn is_used_by_cue(&self, target: WireStreamTargetId) -> bool {
        self.cue_targets.contains(&target)
    }

    /// The pending or not-started refusal for Retry on a destination with
    /// `desired_running`, or `None` when Retry is offered.
    #[must_use]
    pub fn retry_refusal(
        &self,
        target: WireStreamTargetId,
        desired_running: bool,
    ) -> Option<OutputRefusal> {
        if self.is_pending(target) {
            Some(OutputRefusal::StreamPending)
        } else if !desired_running {
            Some(OutputRefusal::StreamNotStarted)
        } else {
            None
        }
    }
}

/// Pending output-command state projected from unresolved protocol payloads.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PendingOutputState {
    /// Per-slot recording pending flags, in fixed slot order.
    pub recording_pending: [bool; RECORDER_SLOT_COUNT],
    /// Targets with an unresolved stream or destination command, in
    /// first-pending order without duplicates.
    pub stream_pending_targets: Vec<WireStreamTargetId>,
    /// Whether an unresolved Start all or Stop all command exists.
    pub stream_group_pending: bool,
}

impl PendingOutputState {
    /// Projects the unresolved command payloads `payloads` in arrival order.
    #[must_use]
    pub fn from_payloads<'a>(payloads: impl IntoIterator<Item = &'a CommandPayload>) -> Self {
        let mut state = Self::default();
        for payload in payloads {
            state.observe(payload);
        }
        state
    }

    /// Records one unresolved command payload in arrival order.
    pub fn observe(&mut self, payload: &CommandPayload) {
        match payload {
            CommandPayload::RecordStart { recorder } | CommandPayload::RecordStop { recorder } => {
                let slot = usize::from(recorder.get()) - 1;
                if let Some(flag) = self.recording_pending.get_mut(slot) {
                    *flag = true;
                }
            }
            CommandPayload::StreamStart { target }
            | CommandPayload::StreamStop { target }
            | CommandPayload::StreamRetry { target }
            | CommandPayload::SetStreamTarget { target, .. }
            | CommandPayload::RemoveStreamTarget { target } => {
                if !self.stream_pending_targets.contains(target) {
                    self.stream_pending_targets.push(*target);
                }
            }
            CommandPayload::StreamStartAll | CommandPayload::StreamStopAll => {
                self.stream_group_pending = true;
            }
            _ => {}
        }
    }
}

/// A toolkit-free stream destination configuration or removal intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StreamTargetIntent {
    /// Adds or reconfigures one destination (Protocol 2.52); the key and SRT
    /// passphrase use `SecretEdit`, whose `Debug` form never shows a secret.
    Set {
        target: WireStreamTargetId,
        config: Box<StreamTargetConfig>,
        stream_key: SecretEdit,
        srt_passphrase: SecretEdit,
    },
    /// Removes one stopped destination no cue list starts or stops.
    Remove { target: WireStreamTargetId },
}

impl StreamTargetIntent {
    /// The destination this intent addresses.
    #[must_use]
    pub const fn target(&self) -> WireStreamTargetId {
        match self {
            Self::Set { target, .. } | Self::Remove { target } => *target,
        }
    }

    /// The destination configuration/removal is a project edit.
    #[must_use]
    pub const fn permission(&self) -> ControlPermission {
        ControlPermission::EditProject
    }

    /// Whether this intent is an ordered command that must never be
    /// coalesced away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(&self) -> bool {
        true
    }

    /// The exact protocol payload for this intent, with no authored-list
    /// position so an edit keeps its place and an add appends.
    #[must_use]
    pub fn command_payload(self) -> CommandPayload {
        match self {
            Self::Set {
                target,
                config,
                stream_key,
                srt_passphrase,
            } => CommandPayload::SetStreamTarget {
                target,
                config,
                stream_key,
                srt_passphrase,
                position: None,
            },
            Self::Remove { target } => CommandPayload::RemoveStreamTarget { target },
        }
    }
}

/// One toolkit-free recording or streaming output intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OutputIntent {
    Recording(RecordingAction),
    Stream(StreamAction),
    StreamGroup(StreamGroupAction),
    SetStreamTarget {
        target: WireStreamTargetId,
        config: Box<StreamTargetConfig>,
        stream_key: SecretEdit,
        srt_passphrase: SecretEdit,
    },
    RemoveStreamTarget {
        target: WireStreamTargetId,
    },
}

impl From<RecordingAction> for OutputIntent {
    fn from(action: RecordingAction) -> Self {
        Self::Recording(action)
    }
}

impl From<StreamAction> for OutputIntent {
    fn from(action: StreamAction) -> Self {
        Self::Stream(action)
    }
}

impl From<StreamGroupAction> for OutputIntent {
    fn from(action: StreamGroupAction) -> Self {
        Self::StreamGroup(action)
    }
}

impl From<StreamTargetIntent> for OutputIntent {
    fn from(intent: StreamTargetIntent) -> Self {
        match intent {
            StreamTargetIntent::Set {
                target,
                config,
                stream_key,
                srt_passphrase,
            } => Self::SetStreamTarget {
                target,
                config,
                stream_key,
                srt_passphrase,
            },
            StreamTargetIntent::Remove { target } => Self::RemoveStreamTarget { target },
        }
    }
}

impl OutputIntent {
    /// The session permission this intent needs: transport controls use
    /// `transition`, destination configuration/removal uses `edit_project`.
    #[must_use]
    pub const fn permission(&self) -> ControlPermission {
        match self {
            Self::Recording(action) => action.permission(),
            Self::Stream(action) => action.permission(),
            Self::StreamGroup(action) => action.permission(),
            Self::SetStreamTarget { .. } | Self::RemoveStreamTarget { .. } => {
                ControlPermission::EditProject
            }
        }
    }

    /// Whether this intent is an ordered command that must never be
    /// coalesced away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(&self) -> bool {
        true
    }

    /// The exact protocol payload for this intent, validating stale targets
    /// and outputs against the latest confirmed view where the worker does.
    ///
    /// # Errors
    ///
    /// Returns the session or stale-roster refusal that blocks payload
    /// resolution.
    pub fn command_payload(
        self,
        view: Option<&ClientView>,
    ) -> Result<CommandPayload, OutputRefusal> {
        match self {
            Self::Recording(action) => Ok(action.command_payload()),
            Self::Stream(action) => {
                let view = view.ok_or(OutputRefusal::Session(Refusal::NotSynchronized))?;
                if !view
                    .streams
                    .iter()
                    .any(|stream| stream.target == action.target().get())
                {
                    return Err(OutputRefusal::UnknownStreamTarget(action.target()));
                }
                Ok(action.command_payload())
            }
            Self::StreamGroup(action) => {
                let view = view.ok_or(OutputRefusal::Session(Refusal::NotSynchronized))?;
                if view.streams.is_empty() {
                    return Err(OutputRefusal::NoStreamTargets);
                }
                Ok(action.command_payload())
            }
            Self::SetStreamTarget {
                target,
                config,
                stream_key,
                srt_passphrase,
            } => {
                let view = view.ok_or(OutputRefusal::Session(Refusal::NotSynchronized))?;
                if !view
                    .outputs
                    .iter()
                    .any(|output| output.output == config.output.to_domain())
                {
                    return Err(OutputRefusal::UnknownOutput(config.output));
                }
                Ok(CommandPayload::SetStreamTarget {
                    target,
                    config,
                    stream_key,
                    srt_passphrase,
                    position: None,
                })
            }
            Self::RemoveStreamTarget { target } => {
                let view = view.ok_or(OutputRefusal::Session(Refusal::NotSynchronized))?;
                if view.stream_target(target.get()).is_none()
                    && !view
                        .streams
                        .iter()
                        .any(|stream| stream.target == target.get())
                {
                    return Err(OutputRefusal::UnknownStreamTarget(target));
                }
                Ok(CommandPayload::RemoveStreamTarget { target })
            }
        }
    }
}

/// Why a recording or streaming output control or intent is unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputRefusal {
    /// Connection, synchronization or permission gate from the shared
    /// switching gate.
    Session(Refusal),
    /// Destination edits are refused while the project padlock is engaged.
    ProjectLocked,
    /// A recording command for the addressed slot is still unresolved.
    RecordingPending,
    /// This recorder slot has no recording output configured.
    RecorderNotConfigured,
    /// An earlier command for this stream target is still unresolved.
    StreamPending,
    /// An earlier Start all or Stop all command is still unresolved.
    StreamGroupPending,
    /// The show has no configured stream targets.
    NoStreamTargets,
    /// Every configured destination is already desired running.
    AllStreamsStarted,
    /// No configured destination is desired running.
    NoStreamsStarted,
    /// Retry is only offered while the destination is desired running.
    StreamNotStarted,
    /// The destination's settings have not synchronized yet.
    StreamNoConfig,
    /// A running destination must be stopped before it is edited or removed.
    StreamRunning,
    /// A cue list starts or stops this destination; removal is refused.
    StreamInCue,
    /// The show has no output a new destination could publish.
    StreamNoOutputs,
    /// The show already has the maximum number of destinations.
    StreamTargetsFull,
    /// An edit changes nothing.
    StreamUnchanged,
    /// Another destination already uses the edited name.
    StreamNameTaken,
    /// The destination configuration fails its wire bounds.
    InvalidStreamConfig,
    /// The stream-key edit cannot produce a valid key for the protocol.
    InvalidStreamKey,
    /// The SRT passphrase edit cannot produce a valid passphrase for the
    /// protocol.
    InvalidSrtPassphrase,
    /// The addressed destination is not in the replicated roster.
    UnknownStreamTarget(WireStreamTargetId),
    /// The configured output no longer exists.
    UnknownOutput(WireOutputId),
    /// The current desired flag or state disallows the exact action.
    StateDisallows,
}

impl OutputRefusal {
    /// The typed message key for this refusal.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::Session(refusal) => refusal.message(),
            Self::ProjectLocked => Msg::ReasonProjectLocked,
            Self::RecordingPending => Msg::ReasonRecordingPending,
            Self::RecorderNotConfigured => Msg::ReasonRecorderNotConfigured,
            Self::StreamPending => Msg::ReasonStreamPending,
            Self::StreamGroupPending => Msg::ReasonStreamGroupPending,
            Self::NoStreamTargets => Msg::ReasonNoStreamTargets,
            Self::AllStreamsStarted => Msg::ReasonAllStreamsStarted,
            Self::NoStreamsStarted => Msg::ReasonNoStreamsStarted,
            Self::StreamNotStarted => Msg::ReasonStreamNotStarted,
            Self::StreamNoConfig => Msg::ReasonStreamNoConfig,
            Self::StreamRunning => Msg::ReasonStreamRunning,
            Self::StreamInCue => Msg::ReasonStreamInCue,
            Self::StreamNoOutputs => Msg::ReasonStreamNoOutputs,
            Self::StreamTargetsFull => Msg::ReasonStreamTargetsFull,
            Self::StreamUnchanged => Msg::ReasonStreamUnchanged,
            Self::StreamNameTaken => Msg::StreamErrNameTaken,
            Self::InvalidStreamConfig | Self::UnknownStreamTarget(_) | Self::StateDisallows => {
                Msg::ReasonStateDisallows
            }
            Self::InvalidStreamKey => Msg::StreamErrKeyChars,
            Self::InvalidSrtPassphrase => Msg::StreamErrPassphraseChars,
            Self::UnknownOutput(_) => Msg::StreamErrOutput,
        }
    }

    /// The refusal worded in `locale`.
    #[must_use]
    pub fn text(self, locale: Locale) -> &'static str {
        locale.text(self.message())
    }

    /// The English refusal text, for `&'static str` call sites.
    #[must_use]
    pub const fn english(self) -> &'static str {
        self.message().en()
    }
}

impl From<Refusal> for OutputRefusal {
    fn from(refusal: Refusal) -> Self {
        Self::Session(refusal)
    }
}

/// Session gates and project padlock for output workflow controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent session and lock gates
pub struct OutputGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub can_transition: bool,
    pub can_edit_project: bool,
    pub project_locked: bool,
}

impl OutputGate {
    /// Builds the gate from the shared switching control gate. Output
    /// controls never depend on manual or timed transition in-flight gates,
    /// and the project padlock is carried separately because the switching
    /// gate does not own it.
    #[must_use]
    pub const fn from_control(gate: ControlGate) -> Self {
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            can_transition: gate.permissions.transition,
            can_edit_project: gate.permissions.edit_project,
            project_locked: false,
        }
    }

    /// The shared switching gate this adapter represents; output controls
    /// ignore transition in-flight state and the padlock is not represented.
    #[must_use]
    pub const fn control_gate(self) -> ControlGate {
        ControlGate {
            connection: self.connection_status,
            has_view: self.has_view,
            permissions: SessionPermissions {
                select_preview: false,
                transition: self.can_transition,
                control_audio: false,
                edit_project: self.can_edit_project,
            },
            manual_transition_in_flight: false,
            transition_in_flight: false,
        }
    }

    /// Adds the project padlock state.
    #[must_use]
    pub const fn with_project_locked(mut self, locked: bool) -> Self {
        self.project_locked = locked;
        self
    }

    /// The first gate that blocks a control needing `permission`, in the
    /// order an operator would fix them: connection, synchronized state, then
    /// the session grant. Output controls only use `transition` and
    /// `edit_project`; the other permissions are treated as denied.
    #[must_use]
    pub const fn permission_refusal(self, permission: ControlPermission) -> Option<Refusal> {
        match self.connection_status {
            StudioConnectionStatus::Ready => {}
            StudioConnectionStatus::ProtocolMismatch => {
                return Some(Refusal::ProtocolMismatch);
            }
            StudioConnectionStatus::Failed => return Some(Refusal::ConnectionFailed),
            StudioConnectionStatus::Disconnected => return Some(Refusal::NoConnection),
            StudioConnectionStatus::Launching
            | StudioConnectionStatus::Connecting
            | StudioConnectionStatus::Synchronizing
            | StudioConnectionStatus::Backoff => return Some(Refusal::NotReady),
        }
        if !self.has_view {
            return Some(Refusal::NotSynchronized);
        }
        let allowed = match permission {
            ControlPermission::Transition => self.can_transition,
            ControlPermission::EditProject => self.can_edit_project,
            ControlPermission::SelectPreview | ControlPermission::ControlAudio => false,
        };
        if !allowed {
            return Some(Refusal::PermissionDenied(permission));
        }
        None
    }

    /// The first gate that refuses recording transport controls.
    #[must_use]
    pub const fn recording_refusal(self) -> Option<Refusal> {
        self.permission_refusal(ControlPermission::Transition)
    }

    /// The first gate that refuses stream transport controls.
    #[must_use]
    pub const fn streaming_refusal(self) -> Option<Refusal> {
        self.permission_refusal(ControlPermission::Transition)
    }

    /// The first gate that refuses stream destination edits: session gates
    /// first, then the project padlock.
    ///
    /// # Errors
    ///
    /// Returns the session or padlock refusal that blocks destination edits.
    pub const fn target_edit_refusal(self) -> Result<(), OutputRefusal> {
        if let Some(refusal) = self.permission_refusal(ControlPermission::EditProject) {
            return Err(OutputRefusal::Session(refusal));
        }
        if self.project_locked {
            return Err(OutputRefusal::ProjectLocked);
        }
        Ok(())
    }

    /// Resolves adding a new stream destination against the session gates,
    /// project padlock, show outputs and the destination-count limit.
    ///
    /// `roster` is the renderer's stream list; its entries count as known ids
    /// alongside the configured settings in `view` and destinations in
    /// `workflow.pending_targets`.
    ///
    /// # Errors
    ///
    /// Returns the session, padlock, no-outputs or roster-full refusal that
    /// blocks adding a destination.
    pub fn resolve_stream_target_add(
        self,
        view: Option<&ClientView>,
        roster: &[StreamStatus],
        workflow: &StreamWorkflowState,
    ) -> Result<(), OutputRefusal> {
        self.target_edit_refusal()?;
        if view.is_some_and(|view| view.outputs.is_empty()) {
            return Err(OutputRefusal::StreamNoOutputs);
        }
        if known_stream_target_ids(roster, view, &workflow.pending_targets).len()
            >= MAX_STREAM_TARGETS
        {
            return Err(OutputRefusal::StreamTargetsFull);
        }
        Ok(())
    }

    /// Resolves editing one stream destination against the session gates,
    /// project padlock, pending state, configured settings and the roster's
    /// authoritative desired flag.
    ///
    /// The configured entry is looked up in `view`; the running check uses
    /// `roster`, the renderer's stream list.
    ///
    /// # Errors
    ///
    /// Returns the session, padlock, pending, no-settings or running refusal
    /// that blocks editing the destination.
    pub fn resolve_stream_target_edit(
        self,
        view: Option<&ClientView>,
        roster: &[StreamStatus],
        workflow: &StreamWorkflowState,
        target: WireStreamTargetId,
    ) -> Result<(), OutputRefusal> {
        self.target_edit_refusal()?;
        if workflow.is_pending(target) {
            return Err(OutputRefusal::StreamPending);
        }
        if view
            .and_then(|view| view.stream_target(target.get()))
            .is_none()
        {
            return Err(OutputRefusal::StreamNoConfig);
        }
        if roster
            .iter()
            .any(|stream| stream.target == target.get() && stream.desired_running)
        {
            return Err(OutputRefusal::StreamRunning);
        }
        Ok(())
    }

    /// Resolves removing one stream destination: the edit gates and pending
    /// checks, then cue-list usage.
    ///
    /// # Errors
    ///
    /// Returns the refusal that blocks editing the destination, or the
    /// cue-usage refusal when a cue list starts or stops it.
    pub fn resolve_stream_target_remove(
        self,
        view: Option<&ClientView>,
        roster: &[StreamStatus],
        workflow: &StreamWorkflowState,
        target: WireStreamTargetId,
    ) -> Result<(), OutputRefusal> {
        self.resolve_stream_target_edit(view, roster, workflow, target)?;
        if workflow.is_used_by_cue(target) {
            return Err(OutputRefusal::StreamInCue);
        }
        Ok(())
    }

    /// Computes per-slot recording availability without drawing or
    /// dispatching intents.
    #[must_use]
    pub fn recording_availability(self, state: &RecordingState) -> RecordingAvailability {
        let base = self.recording_refusal().is_none();
        RecordingAvailability {
            slots: core::array::from_fn(|index| {
                let slot = state.slots[index];
                let enabled = base && !slot.pending;
                RecordingSlotAvailability {
                    desired_active: slot.desired_active,
                    start: enabled && !slot.unconfigured() && !slot.desired_active,
                    stop: enabled && slot.desired_active,
                    pending: slot.pending,
                    unconfigured: slot.unconfigured(),
                    failed: slot.failed(),
                    realized: slot.realized,
                }
            }),
        }
    }

    /// Resolves one recording action against the session gates and the
    /// addressed slot's authoritative desired flag.
    ///
    /// A slot reported unconfigured refuses Start but can still be stopped
    /// when a start was requested anyway. A realized failure does not change
    /// the desired-flag rule; Start is offered again once desired is off.
    ///
    /// # Errors
    ///
    /// Returns the session, pending, unconfigured or desired-flag refusal
    /// that blocks the action.
    pub fn resolve_recording(
        self,
        state: &RecordingState,
        requested: RecordingAction,
    ) -> Result<RecordingAction, OutputRefusal> {
        if let Some(refusal) = self.recording_refusal() {
            return Err(OutputRefusal::Session(refusal));
        }
        let slot = state.slot(requested.recorder());
        if slot.pending {
            return Err(OutputRefusal::RecordingPending);
        }
        if requested.starts() && slot.unconfigured() {
            return Err(OutputRefusal::RecorderNotConfigured);
        }
        let allowed = if requested.starts() {
            !slot.desired_active
        } else {
            slot.desired_active
        };
        if allowed {
            Ok(requested)
        } else {
            Err(OutputRefusal::StateDisallows)
        }
    }

    /// Resolves one stream action against the session gates, pending state,
    /// replicated roster and addressed target's authoritative desired flag.
    ///
    /// # Errors
    ///
    /// Returns the session, synchronization, pending, stale-target,
    /// not-started or desired-flag refusal that blocks the action.
    pub fn resolve_stream(
        self,
        view: Option<&ClientView>,
        workflow: &StreamWorkflowState,
        requested: StreamAction,
    ) -> Result<StreamAction, OutputRefusal> {
        self.resolve_stream_in_roster(
            view.map(|view| view.streams.as_slice()),
            workflow,
            requested,
        )
    }

    /// Resolves one stream action against the session gates, pending state,
    /// an explicit roster snapshot and the addressed target's authoritative
    /// desired flag.
    ///
    /// # Errors
    ///
    /// Returns the session, synchronization, pending, stale-target,
    /// not-started or desired-flag refusal that blocks the action.
    pub fn resolve_stream_in_roster(
        self,
        streams: Option<&[StreamStatus]>,
        workflow: &StreamWorkflowState,
        requested: StreamAction,
    ) -> Result<StreamAction, OutputRefusal> {
        if let Some(refusal) = self.streaming_refusal() {
            return Err(OutputRefusal::Session(refusal));
        }
        let streams = streams.ok_or(OutputRefusal::Session(Refusal::NotSynchronized))?;
        let target = requested.target();
        if workflow.is_pending(target) {
            return Err(OutputRefusal::StreamPending);
        }
        let stream = streams
            .iter()
            .find(|stream| stream.target == target.get())
            .ok_or(OutputRefusal::UnknownStreamTarget(target))?;
        match requested {
            StreamAction::Retry(_) => workflow
                .retry_refusal(target, stream.desired_running)
                .map_or(Ok(requested), Err),
            StreamAction::Start(_) | StreamAction::Stop(_) => {
                if StreamAction::for_stream(stream) == requested {
                    Ok(requested)
                } else {
                    Err(OutputRefusal::StateDisallows)
                }
            }
        }
    }

    /// Resolves one group action: the session gates, no group command still
    /// unresolved, and at least one destination it would change.
    ///
    /// # Errors
    ///
    /// Returns the session, no-targets, group-pending or nothing-to-change
    /// refusal that blocks the action.
    pub fn resolve_stream_group(
        self,
        view: Option<&ClientView>,
        workflow: &StreamWorkflowState,
        requested: StreamGroupAction,
    ) -> Result<StreamGroupAction, OutputRefusal> {
        self.resolve_stream_group_in_roster(
            view.map(|view| view.streams.as_slice()),
            workflow,
            requested,
        )
    }

    /// Resolves one group action against the session gates, an explicit
    /// roster snapshot and the pending group state.
    ///
    /// # Errors
    ///
    /// Returns the session, no-targets, group-pending or nothing-to-change
    /// refusal that blocks the action.
    pub fn resolve_stream_group_in_roster(
        self,
        streams: Option<&[StreamStatus]>,
        workflow: &StreamWorkflowState,
        requested: StreamGroupAction,
    ) -> Result<StreamGroupAction, OutputRefusal> {
        if let Some(refusal) = self.streaming_refusal() {
            return Err(OutputRefusal::Session(refusal));
        }
        let streams = streams.ok_or(OutputRefusal::Session(Refusal::NotSynchronized))?;
        if streams.is_empty() {
            return Err(OutputRefusal::NoStreamTargets);
        }
        if workflow.group_pending {
            return Err(OutputRefusal::StreamGroupPending);
        }
        let any_running = streams.iter().any(|stream| stream.desired_running);
        let any_stopped = streams.iter().any(|stream| !stream.desired_running);
        match requested {
            StreamGroupAction::StartAll if !any_stopped => Err(OutputRefusal::AllStreamsStarted),
            StreamGroupAction::StopAll if !any_running => Err(OutputRefusal::NoStreamsStarted),
            StreamGroupAction::StartAll | StreamGroupAction::StopAll => Ok(requested),
        }
    }

    /// Resolves one stream destination configuration or removal intent
    /// against the session gates, project padlock, pending state, replicated
    /// roster and show-level invariants.
    ///
    /// # Errors
    ///
    /// Returns the session, padlock, pending, running, cue-usage, unchanged,
    /// unknown-output, invalid-configuration or invalid-secret refusal that
    /// blocks the intent.
    #[allow(clippy::too_many_lines)] // one validation path for add, edit and remove
    pub fn resolve_stream_target(
        self,
        view: Option<&ClientView>,
        workflow: &StreamWorkflowState,
        intent: StreamTargetIntent,
    ) -> Result<StreamTargetIntent, OutputRefusal> {
        self.target_edit_refusal()?;
        let view = view.ok_or(OutputRefusal::Session(Refusal::NotSynchronized))?;
        match intent {
            StreamTargetIntent::Set {
                target,
                config,
                stream_key,
                srt_passphrase,
            } => {
                let existing = view.stream_target(target.get());
                if let Some(entry) = existing {
                    if workflow.is_pending(target) {
                        return Err(OutputRefusal::StreamPending);
                    }
                    if stream_desired_running(view, target) {
                        return Err(OutputRefusal::StreamRunning);
                    }
                    validate_stream_target_config(
                        view,
                        target,
                        &config,
                        &stream_key,
                        &srt_passphrase,
                        Some(entry),
                    )?;
                    if stream_target_is_unchanged(
                        Some(&entry.config),
                        &config,
                        &stream_key,
                        &srt_passphrase,
                    ) {
                        return Err(OutputRefusal::StreamUnchanged);
                    }
                } else {
                    if view.outputs.is_empty() {
                        return Err(OutputRefusal::StreamNoOutputs);
                    }
                    if known_stream_targets(view, workflow).len() >= MAX_STREAM_TARGETS {
                        return Err(OutputRefusal::StreamTargetsFull);
                    }
                    if workflow.is_pending(target) || stream_known(view, target) {
                        return Err(OutputRefusal::StreamPending);
                    }
                    validate_stream_target_config(
                        view,
                        target,
                        &config,
                        &stream_key,
                        &srt_passphrase,
                        None,
                    )?;
                }
                Ok(StreamTargetIntent::Set {
                    target,
                    config,
                    stream_key,
                    srt_passphrase,
                })
            }
            StreamTargetIntent::Remove { target } => {
                if workflow.is_pending(target) {
                    return Err(OutputRefusal::StreamPending);
                }
                if view.stream_target(target.get()).is_none() {
                    return Err(OutputRefusal::StreamNoConfig);
                }
                if stream_desired_running(view, target) {
                    return Err(OutputRefusal::StreamRunning);
                }
                if workflow.is_used_by_cue(target) {
                    return Err(OutputRefusal::StreamInCue);
                }
                Ok(StreamTargetIntent::Remove { target })
            }
        }
    }

    /// Per-row stream availability for one replicated roster entry.
    #[must_use]
    pub fn stream_row_availability(
        self,
        view: Option<&ClientView>,
        workflow: &StreamWorkflowState,
        stream: &StreamStatus,
    ) -> StreamRowAvailability {
        let target = WireStreamTargetId::new(stream.target);
        let transition = self.streaming_refusal().is_none();
        let edit = self.target_edit_refusal().is_ok();
        let pending = workflow.is_pending(target);
        let configured = view.is_some_and(|view| view.stream_target(stream.target).is_some());
        let stopped = !stream.desired_running;
        StreamRowAvailability {
            start: transition && !pending && stopped,
            stop: transition && !pending && !stopped,
            retry: transition && !pending && !stopped,
            edit: edit && configured && !pending && stopped,
            remove: edit && configured && !pending && stopped && !workflow.is_used_by_cue(target),
        }
    }

    /// Group stream availability without drawing or dispatching intents.
    #[must_use]
    pub fn streaming_availability(
        self,
        view: Option<&ClientView>,
        workflow: &StreamWorkflowState,
    ) -> StreamingAvailability {
        StreamingAvailability {
            start_all: self
                .resolve_stream_group(view, workflow, StreamGroupAction::StartAll)
                .is_ok(),
            stop_all: self
                .resolve_stream_group(view, workflow, StreamGroupAction::StopAll)
                .is_ok(),
        }
    }
}

/// Recording slot availability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent availability and status flags
pub struct RecordingSlotAvailability {
    pub desired_active: bool,
    /// Start is offered only while stopped, not pending and configured.
    pub start: bool,
    /// Stop is offered only while desired active and not pending.
    pub stop: bool,
    pub pending: bool,
    pub unconfigured: bool,
    pub failed: bool,
    pub realized: Option<RecorderRealizedState>,
}

/// Recording availability for both fixed recorder slots.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecordingAvailability {
    pub slots: [RecordingSlotAvailability; RECORDER_SLOT_COUNT],
}

/// Per-row stream availability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent per-action availability flags
pub struct StreamRowAvailability {
    pub start: bool,
    pub stop: bool,
    pub retry: bool,
    pub edit: bool,
    pub remove: bool,
}

/// Stream group availability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamingAvailability {
    pub start_all: bool,
    pub stop_all: bool,
}

/// Computes recording availability without drawing or dispatching intents.
#[must_use]
pub fn recording_availability(gate: OutputGate, state: &RecordingState) -> RecordingAvailability {
    gate.recording_availability(state)
}

/// Computes stream group availability without drawing or dispatching intents.
#[must_use]
pub fn streaming_availability(
    gate: OutputGate,
    view: Option<&ClientView>,
    workflow: &StreamWorkflowState,
) -> StreamingAvailability {
    gate.streaming_availability(view, workflow)
}

/// Every destination id the console knows: the renderer's roster, the
/// configured settings and destinations with commands in flight, sorted
/// ascending and deduplicated.
#[must_use]
pub fn known_stream_target_ids(
    roster: &[StreamStatus],
    view: Option<&ClientView>,
    pending_targets: &[WireStreamTargetId],
) -> Vec<NonZeroU128> {
    let mut ids: Vec<NonZeroU128> = roster.iter().map(|stream| stream.target).collect();
    if let Some(view) = view {
        ids.extend(view.stream_targets.iter().map(|entry| entry.target.get()));
    }
    ids.extend(pending_targets.iter().map(|target| target.get()));
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// The id a new destination takes: one past the highest id the console
/// knows, so it never collides with a destination or an add in flight.
#[must_use]
pub fn next_stream_target_id(
    roster: &[StreamStatus],
    view: Option<&ClientView>,
    pending_targets: &[WireStreamTargetId],
) -> Option<WireStreamTargetId> {
    let next = known_stream_target_ids(roster, view, pending_targets)
        .last()
        .map_or(Some(1), |highest| highest.get().checked_add(1))?;
    NonZeroU128::new(next).map(WireStreamTargetId::new)
}

/// Whether `target` collides with a known destination or an add in flight.
#[must_use]
pub fn stream_target_id_is_known(
    roster: &[StreamStatus],
    view: Option<&ClientView>,
    pending_targets: &[WireStreamTargetId],
    target: WireStreamTargetId,
) -> bool {
    known_stream_target_ids(roster, view, pending_targets).contains(&target.get())
}

/// The names of every destination but `target`, from the renderer's roster
/// and the configured settings.
#[must_use]
pub fn other_stream_target_names(
    roster: &[StreamStatus],
    view: Option<&ClientView>,
    target: WireStreamTargetId,
) -> Vec<String> {
    let mut names: Vec<String> = roster
        .iter()
        .filter(|stream| stream.target != target.get())
        .map(|stream| stream.name.clone())
        .collect();
    if let Some(view) = view {
        names.extend(
            view.stream_targets
                .iter()
                .filter(|entry| entry.target != target)
                .map(|entry| entry.config.name.clone()),
        );
    }
    names
}

/// Whether an edit changes nothing: the configuration equals the existing
/// one and both secrets are kept.
#[must_use]
pub fn stream_target_is_unchanged(
    original: Option<&StreamTargetConfig>,
    config: &StreamTargetConfig,
    stream_key: &SecretEdit,
    srt_passphrase: &SecretEdit,
) -> bool {
    original == Some(config)
        && *stream_key == SecretEdit::Keep
        && *srt_passphrase == SecretEdit::Keep
}

/// Why a typed stream key cannot be used with a protocol, in the
/// destination form's field-message terms.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamKeyProblem {
    /// Not key-shaped: fewer than 4 or more than 512 bytes, non-printable or
    /// whitespace, containing `/`, or the redaction marker.
    Chars,
    /// An SRT key cannot contain `&` or `?`.
    SrtSeparator,
}

/// The first problem with `key` for `protocol`, or `None` when it is valid.
#[must_use]
pub fn stream_key_problem(protocol: StreamTargetProtocol, key: &str) -> Option<StreamKeyProblem> {
    if !stream_key_is_valid(key)
        || key.len() < MIN_STREAM_KEY_BYTES
        || key.contains('/')
        || key == REDACTED_KEY
    {
        return Some(StreamKeyProblem::Chars);
    }
    if protocol == StreamTargetProtocol::Srt && key.contains(['&', '?']) {
        return Some(StreamKeyProblem::SrtSeparator);
    }
    None
}

/// Why `endpoint` is not a valid scheme-relative endpoint for `protocol`,
/// mirroring the daemon's rules: `host[:port]/app[/path]` for RTMP/RTMPS,
/// `host[:port]` for SRT, and an absolute directory for HLS.
#[must_use]
pub fn stream_endpoint_problem(protocol: StreamTargetProtocol, endpoint: &str) -> Option<Msg> {
    if endpoint.is_empty() {
        return Some(Msg::StreamErrEndpointEmpty);
    }
    if endpoint.len() > MAX_STREAM_TARGET_ENDPOINT_BYTES {
        return Some(Msg::StreamErrEndpointLong);
    }
    if !endpoint.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return Some(Msg::StreamErrEndpointChars);
    }
    if endpoint.contains("://") {
        return Some(Msg::StreamErrEndpointScheme);
    }
    if endpoint.contains(['?', '#']) {
        return Some(Msg::StreamErrEndpointQuery);
    }
    match protocol {
        StreamTargetProtocol::Rtmp | StreamTargetProtocol::Rtmps => {
            let Some((authority, path)) = endpoint.split_once('/') else {
                return Some(Msg::StreamErrEndpointApp);
            };
            if authority.is_empty() || authority.starts_with(':') {
                return Some(Msg::StreamErrEndpointHost);
            }
            if authority.contains('@') {
                return Some(Msg::StreamErrEndpointCredentials);
            }
            if path.split('/').any(str::is_empty) {
                return Some(Msg::StreamErrEndpointSegments);
            }
        }
        StreamTargetProtocol::Srt => {
            if endpoint.contains('/') {
                return Some(Msg::StreamErrEndpointSrtPath);
            }
            if endpoint.split(':').next().is_none_or(str::is_empty) {
                return Some(Msg::StreamErrEndpointHost);
            }
            if endpoint.contains('@') {
                return Some(Msg::StreamErrEndpointCredentials);
            }
        }
        StreamTargetProtocol::Omt => {
            let Some((host, port)) = endpoint.rsplit_once(':') else {
                return Some(Msg::StreamErrEndpointPort);
            };
            if host.is_empty() {
                return Some(Msg::StreamErrEndpointHost);
            }
            if port.parse::<u16>().ok().is_none_or(|port| port == 0) {
                return Some(Msg::StreamErrEndpointPort);
            }
        }
        StreamTargetProtocol::Hls => {
            let Some(path) = endpoint.strip_prefix('/') else {
                return Some(Msg::StreamErrEndpointAbsolute);
            };
            if path
                .split('/')
                .any(|segment| segment.is_empty() || segment == "." || segment == "..")
            {
                return Some(Msg::StreamErrEndpointSegments);
            }
        }
    }
    None
}

/// Coalesces an adjacent output intent when it is a replaceable value.
///
/// Recording, stream and group transport commands are observable takes, and
/// destination edits are ordered project edits; the baseline worker has no
/// coalescing arm for any of them. They are therefore never merged. The
/// policy lives here so both renderers and the worker queue agree.
#[must_use]
pub fn coalesce_adjacent(_tail: &mut OutputIntent, _incoming: &OutputIntent) -> bool {
    false
}

fn stream_known(view: &ClientView, target: WireStreamTargetId) -> bool {
    view.streams
        .iter()
        .any(|stream| stream.target == target.get())
        || view.stream_target(target.get()).is_some()
}

fn stream_desired_running(view: &ClientView, target: WireStreamTargetId) -> bool {
    view.streams
        .iter()
        .any(|stream| stream.target == target.get() && stream.desired_running)
}

fn known_stream_targets(
    view: &ClientView,
    workflow: &StreamWorkflowState,
) -> BTreeSet<core::num::NonZeroU128> {
    let mut ids = BTreeSet::new();
    ids.extend(view.streams.iter().map(|stream| stream.target));
    ids.extend(view.stream_targets.iter().map(|entry| entry.target.get()));
    ids.extend(workflow.pending_targets.iter().map(|target| target.get()));
    ids
}

fn validate_stream_target_config(
    view: &ClientView,
    target: WireStreamTargetId,
    config: &StreamTargetConfig,
    stream_key: &SecretEdit,
    srt_passphrase: &SecretEdit,
    existing: Option<&StreamTargetEntry>,
) -> Result<(), OutputRefusal> {
    if !config.is_valid() {
        return Err(OutputRefusal::InvalidStreamConfig);
    }
    if !view
        .outputs
        .iter()
        .any(|output| output.output == config.output.to_domain())
    {
        return Err(OutputRefusal::UnknownOutput(config.output));
    }
    let name_taken = view
        .streams
        .iter()
        .filter(|stream| stream.target != target.get())
        .any(|stream| stream.name.eq_ignore_ascii_case(&config.name))
        || view
            .stream_targets
            .iter()
            .filter(|entry| entry.target != target)
            .any(|entry| entry.config.name.eq_ignore_ascii_case(&config.name));
    if name_taken {
        return Err(OutputRefusal::StreamNameTaken);
    }
    let (has_key, has_passphrase) = existing.map_or((false, false), |entry| {
        (entry.has_key, entry.has_passphrase)
    });
    validate_stream_key_edit(config.protocol, stream_key, has_key)?;
    validate_srt_passphrase_edit(config.protocol, srt_passphrase, has_passphrase)?;
    Ok(())
}

fn validate_stream_key_edit(
    protocol: StreamTargetProtocol,
    edit: &SecretEdit,
    stored: bool,
) -> Result<(), OutputRefusal> {
    if !protocol.carries_key() {
        return match edit {
            SecretEdit::Set(_) => Err(OutputRefusal::InvalidStreamKey),
            // A destination switching away from a keyed protocol must clear
            // the stored key; keeping it would leave an unexpected key.
            SecretEdit::Keep if stored => Err(OutputRefusal::InvalidStreamKey),
            SecretEdit::Keep | SecretEdit::Clear => Ok(()),
        };
    }
    match edit {
        SecretEdit::Set(key) if stream_key_problem(protocol, key).is_none() => Ok(()),
        SecretEdit::Keep if stored => Ok(()),
        SecretEdit::Set(_) | SecretEdit::Clear | SecretEdit::Keep => {
            Err(OutputRefusal::InvalidStreamKey)
        }
    }
}

fn validate_srt_passphrase_edit(
    protocol: StreamTargetProtocol,
    edit: &SecretEdit,
    stored: bool,
) -> Result<(), OutputRefusal> {
    if protocol != StreamTargetProtocol::Srt {
        return match edit {
            SecretEdit::Clear => Ok(()),
            SecretEdit::Keep if !stored => Ok(()),
            SecretEdit::Keep | SecretEdit::Set(_) => Err(OutputRefusal::InvalidSrtPassphrase),
        };
    }
    match edit {
        SecretEdit::Set(passphrase) if srt_passphrase_is_valid(passphrase) => Ok(()),
        SecretEdit::Set(_) => Err(OutputRefusal::InvalidSrtPassphrase),
        SecretEdit::Keep | SecretEdit::Clear => Ok(()),
    }
}

/// Every destination a cue list starts or stops.
#[must_use]
pub fn stream_cue_targets(lists: &[CueListStatus]) -> Vec<WireStreamTargetId> {
    let mut targets = Vec::new();
    for list in lists {
        for cue in &list.spec.cues {
            for action in &cue.actions {
                if let WireCueAction::Stream { target, .. } = action
                    && !targets.contains(target)
                {
                    targets.push(*target);
                }
            }
        }
    }
    targets
}

/// Validates one requested stream action against the session gates, the
/// replicated roster, and the addressed target's authoritative desired flag,
/// returning it only when the current state permits exactly that action.
#[must_use]
pub fn stream_action(
    gate: OutputGate,
    streams: &[StreamStatus],
    workflow: &StreamWorkflowState,
    requested: StreamAction,
) -> Option<StreamAction> {
    gate.resolve_stream_in_roster(Some(streams), workflow, requested)
        .ok()
}

/// Validates one group action: the session gates, no group command still
/// unresolved, and at least one destination it would change.
#[must_use]
pub fn stream_group_action(
    gate: OutputGate,
    streams: &[StreamStatus],
    workflow: &StreamWorkflowState,
    requested: StreamGroupAction,
) -> Option<StreamGroupAction> {
    stream_group_unavailable_reason(gate, streams, workflow, requested)
        .is_none()
        .then_some(requested)
}

/// Why a stream group action is unavailable, or `None` when it is available.
#[must_use]
pub fn stream_group_unavailable_reason(
    gate: OutputGate,
    streams: &[StreamStatus],
    workflow: &StreamWorkflowState,
    requested: StreamGroupAction,
) -> Option<&'static str> {
    gate.resolve_stream_group_in_roster(Some(streams), workflow, requested)
        .err()
        .map(OutputRefusal::english)
}

/// The first reason the offered Start/Stop action for `stream` is
/// unavailable, using `fallback` when no pending command explains it.
#[must_use]
pub fn stream_unavailable_reason(
    gate: OutputGate,
    workflow: &StreamWorkflowState,
    stream: &StreamStatus,
    fallback: &'static str,
) -> &'static str {
    let target = WireStreamTargetId::new(stream.target);
    if gate.streaming_refusal().is_none() && workflow.is_pending(target) {
        Msg::ReasonStreamPending.en()
    } else {
        fallback
    }
}

/// The first reason Retry for `stream` is unavailable, using `fallback` when
/// the session refuses streaming before the target's state is considered.
#[must_use]
pub fn retry_unavailable_reason(
    gate: OutputGate,
    workflow: &StreamWorkflowState,
    stream: &StreamStatus,
    fallback: &'static str,
) -> &'static str {
    if gate.streaming_refusal().is_some() {
        return fallback;
    }
    let target = WireStreamTargetId::new(stream.target);
    workflow
        .retry_refusal(target, stream.desired_running)
        .map_or(Msg::ReasonStateDisallows.en(), OutputRefusal::english)
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        EngineIdentity, FadeToBlackPosition, FadeToBlackState, StreamRealizedState,
        StreamReconnect, TransitionFavoriteStatus, WireOutputId,
    };
    use fm_types::{InputId, OutputId, ProjectId};

    use super::*;
    use crate::command_queue::{PendingQueue, QueueFull};
    use crate::i18n::Language;
    use crate::{
        BusSelection, EditLocks, ManualTransitionStatus, OutputStatus, ProjectCursor, SwitcherState,
    };

    const REC_1: WireRecorderSlot = WireRecorderSlot::new(1).expect("slot one exists");
    const REC_2: WireRecorderSlot = WireRecorderSlot::new(2).expect("slot two exists");
    const SECRET: &str = "sk_live_TOPSECRET_42";
    const PASSPHRASE: &str = "srt-PASSPHRASE-secret";

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn output(value: u128) -> OutputId {
        OutputId::new(NonZeroU128::new(value).unwrap())
    }

    fn wire_output(value: u128) -> WireOutputId {
        WireOutputId::new(NonZeroU128::new(value).unwrap())
    }

    fn target(value: u128) -> WireStreamTargetId {
        WireStreamTargetId::new(NonZeroU128::new(value).unwrap())
    }

    fn stream(value: u128, name: &str, desired_running: bool) -> StreamStatus {
        stream_realized(value, name, desired_running, StreamRealizedState::Stopped)
    }

    fn stream_realized(
        value: u128,
        name: &str,
        desired_running: bool,
        realized: StreamRealizedState,
    ) -> StreamStatus {
        StreamStatus {
            target: NonZeroU128::new(value).unwrap(),
            name: name.to_owned(),
            desired_running,
            realized,
            detail: None,
        }
    }

    fn config(
        name: &str,
        protocol: StreamTargetProtocol,
        output: WireOutputId,
    ) -> StreamTargetConfig {
        let endpoint = match protocol {
            StreamTargetProtocol::Hls => "/var/hls/show",
            StreamTargetProtocol::Omt => "127.0.0.1:6500",
            StreamTargetProtocol::Rtmp
            | StreamTargetProtocol::Rtmps
            | StreamTargetProtocol::Srt => "ingest.example/live",
        };
        StreamTargetConfig {
            name: name.to_owned(),
            protocol,
            endpoint: endpoint.to_owned(),
            backup_endpoint: None,
            output,
            reconcile_on_startup: false,
            video_bitrate_kbps: 6_000,
            reconnect: StreamReconnect::DEFAULT,
            srt_latency_ms: (protocol == StreamTargetProtocol::Srt).then_some(120),
            srt_mode: (protocol == StreamTargetProtocol::Srt)
                .then_some(fm_protocol::StreamMode::Caller),
        }
    }

    fn entry(value: u128, name: &str, protocol: StreamTargetProtocol) -> StreamTargetEntry {
        StreamTargetEntry {
            target: target(value),
            config: config(name, protocol, wire_output(1)),
            has_key: protocol.carries_key(),
            ladder_rungs: 0,
            has_passphrase: false,
        }
    }

    fn view_with(
        desired: [bool; RECORDER_SLOT_COUNT],
        streams: Vec<StreamStatus>,
        stream_targets: Vec<StreamTargetEntry>,
        outputs: Vec<OutputStatus>,
    ) -> ClientView {
        let inputs = vec![input(1)];
        let selection = BusSelection::new(input(1), input(1));
        let live = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        ClientView {
            cursor: ProjectCursor {
                project_id: ProjectId::new(NonZeroU128::new(1).unwrap()),
                engine: EngineIdentity {
                    engine_id: "e".into(),
                    state_epoch: 1,
                    log_id: "l".into(),
                },
                revision: Revision::new(1),
            },
            show_name: "Show".into(),
            inputs: inputs.clone(),
            input_names: vec!["Input 1".into()],
            outputs,
            input_audio_strips: Vec::new(),
            stingers: Vec::new(),
            streams,
            recordings: vec![
                fm_protocol::RecordingStatus {
                    recorder: REC_1,
                    desired_active: desired[0],
                },
                fm_protocol::RecordingStatus {
                    recorder: REC_2,
                    desired_active: desired[1],
                },
            ],
            desired_overlays: Vec::new(),
            realized_overlays: Vec::new(),
            switcher: SwitcherState {
                desired: selection,
                realized: selection,
                desired_manual_transition: ManualTransitionStatus::Inactive,
                realized_manual_transition: ManualTransitionStatus::Inactive,
                desired_fade_to_black: live,
                realized_fade_to_black: live,
                runtime_generation: Some(1),
            },
            edit_locks: EditLocks::default(),
            edit_history: fm_protocol::EditHistoryStatus::EMPTY,
            transition_favorites: TransitionFavoriteStatus::defaults(),
            input_lifecycle: inputs
                .iter()
                .map(|_| crate::InputLifecycleStatus::default())
                .collect(),
            input_categories: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: fm_protocol::FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            scope_monitor: fm_protocol::WireScopeMonitorSettings::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: Vec::new(),
            frozen_inputs: Vec::new(),
            display_outputs: Vec::new(),
            display_output_states: Vec::new(),
            display_inventory: None,
            network_streams: Vec::new(),
            capture_inputs: Vec::new(),
            capture_inventory: None,
            system_audio_inputs: Vec::new(),
            system_audio_inventory: None,
            audio_output_inventory: None,
            web_access: None,
            still_inputs: BTreeMap::new(),
            paged: BTreeMap::new(),
            screen_capture_inputs: Vec::new(),
            screen_capture_inventory: None,
            stream_targets,
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    fn fixture_outputs() -> Vec<OutputStatus> {
        vec![
            OutputStatus {
                output: output(1),
                name: "Main".into(),
                aux_bus: None,
                mix_minus: None,
            },
            OutputStatus {
                output: output(2),
                name: "Alt".into(),
                aux_bus: None,
                mix_minus: None,
            },
        ]
    }

    fn fixture_view() -> ClientView {
        view_with(
            [false, false],
            vec![stream(40, "Primary", false), stream(41, "Backup", true)],
            vec![
                entry(40, "Primary", StreamTargetProtocol::Rtmp),
                entry(41, "Backup", StreamTargetProtocol::Srt),
            ],
            fixture_outputs(),
        )
    }

    const AVAILABLE: OutputGate = OutputGate {
        connection_status: StudioConnectionStatus::Ready,
        has_view: true,
        can_transition: true,
        can_edit_project: true,
        project_locked: false,
    };

    fn gate(connection_status: StudioConnectionStatus) -> OutputGate {
        OutputGate {
            connection_status,
            ..AVAILABLE
        }
    }

    fn recording_state(
        desired: [bool; RECORDER_SLOT_COUNT],
        pending: [bool; RECORDER_SLOT_COUNT],
        realized: [Option<RecorderRealizedState>; RECORDER_SLOT_COUNT],
    ) -> RecordingState {
        RecordingState::new(core::array::from_fn(|index| {
            RecorderSlotState::new(desired[index], pending[index], realized[index])
        }))
    }

    fn streams_state() -> StreamWorkflowState {
        StreamWorkflowState::default()
    }

    #[test]
    fn recording_gates_map_connection_view_and_permission_to_typed_refusals() {
        for (connection, refusal) in [
            (
                StudioConnectionStatus::ProtocolMismatch,
                Refusal::ProtocolMismatch,
            ),
            (StudioConnectionStatus::Failed, Refusal::ConnectionFailed),
            (StudioConnectionStatus::Disconnected, Refusal::NoConnection),
            (StudioConnectionStatus::Launching, Refusal::NotReady),
            (StudioConnectionStatus::Connecting, Refusal::NotReady),
            (StudioConnectionStatus::Synchronizing, Refusal::NotReady),
            (StudioConnectionStatus::Backoff, Refusal::NotReady),
        ] {
            let gate = gate(connection);
            assert_eq!(gate.recording_refusal(), Some(refusal));
            assert_eq!(gate.streaming_refusal(), Some(refusal));
            assert_eq!(
                gate.target_edit_refusal(),
                Err(OutputRefusal::Session(refusal))
            );
            let state = recording_state([false, false], [false, false], [None; 2]);
            assert_eq!(
                gate.resolve_recording(&state, RecordingAction::Start(REC_1)),
                Err(OutputRefusal::Session(refusal))
            );
            assert!(
                gate.recording_availability(&state)
                    .slots
                    .iter()
                    .all(|slot| !slot.start && !slot.stop)
            );
        }
        let no_view = OutputGate {
            has_view: false,
            ..AVAILABLE
        };
        assert_eq!(no_view.recording_refusal(), Some(Refusal::NotSynchronized));
        assert_eq!(
            no_view.target_edit_refusal(),
            Err(OutputRefusal::Session(Refusal::NotSynchronized))
        );
        let no_permission = OutputGate {
            can_transition: false,
            can_edit_project: false,
            ..AVAILABLE
        };
        assert_eq!(
            no_permission.recording_refusal(),
            Some(Refusal::PermissionDenied(ControlPermission::Transition))
        );
        assert_eq!(
            no_permission.target_edit_refusal(),
            Err(OutputRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert_eq!(
            gate(StudioConnectionStatus::Ready)
                .with_project_locked(true)
                .target_edit_refusal(),
            Err(OutputRefusal::ProjectLocked)
        );
        assert_eq!(
            OutputRefusal::RecordingPending.english(),
            "an earlier recording command is still pending"
        );
        assert_eq!(
            OutputRefusal::RecordingPending.text(Locale::new(Language::Spanish)),
            "un comando de grabación anterior sigue pendiente"
        );
        assert_eq!(
            OutputRefusal::Session(Refusal::PermissionDenied(ControlPermission::Transition))
                .english(),
            "this session lacks the transition permission"
        );
        assert_eq!(
            OutputRefusal::InvalidStreamKey.english(),
            "use 4 to 512 printable characters, without spaces or /"
        );
        assert_eq!(
            OutputRefusal::StreamNameTaken.english(),
            "another destination already has this name"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one resolution matrix across all recorder slot states
    fn recording_resolution_covers_desired_pending_unconfigured_and_failure_states() {
        let idle = recording_state([false, true], [false, false], [None; 2]);
        assert_eq!(
            AVAILABLE.resolve_recording(&idle, RecordingAction::Start(REC_1)),
            Ok(RecordingAction::Start(REC_1))
        );
        assert_eq!(
            AVAILABLE.resolve_recording(&idle, RecordingAction::Stop(REC_1)),
            Err(OutputRefusal::StateDisallows)
        );
        assert_eq!(
            AVAILABLE.resolve_recording(&idle, RecordingAction::Stop(REC_2)),
            Ok(RecordingAction::Stop(REC_2))
        );
        assert_eq!(
            AVAILABLE.resolve_recording(&idle, RecordingAction::Start(REC_2)),
            Err(OutputRefusal::StateDisallows)
        );

        let pending = recording_state([false, true], [true, true], [None; 2]);
        assert_eq!(
            AVAILABLE.resolve_recording(&pending, RecordingAction::Start(REC_1)),
            Err(OutputRefusal::RecordingPending)
        );
        assert_eq!(
            AVAILABLE.resolve_recording(&pending, RecordingAction::Stop(REC_2)),
            Err(OutputRefusal::RecordingPending)
        );
        let one_pending = recording_state([false, false], [true, false], [None; 2]);
        assert_eq!(
            AVAILABLE.resolve_recording(&one_pending, RecordingAction::Start(REC_1)),
            Err(OutputRefusal::RecordingPending)
        );
        assert_eq!(
            AVAILABLE.resolve_recording(&one_pending, RecordingAction::Start(REC_2)),
            Ok(RecordingAction::Start(REC_2))
        );

        let unconfigured = recording_state(
            [false, true],
            [false, false],
            [
                Some(RecorderRealizedState::Unavailable),
                Some(RecorderRealizedState::Unavailable),
            ],
        );
        assert_eq!(
            AVAILABLE.resolve_recording(&unconfigured, RecordingAction::Start(REC_1)),
            Err(OutputRefusal::RecorderNotConfigured)
        );
        // Stop is still offered for a desired-on slot reported unavailable.
        assert_eq!(
            AVAILABLE.resolve_recording(&unconfigured, RecordingAction::Stop(REC_2)),
            Ok(RecordingAction::Stop(REC_2))
        );
        let unconfigured_available = AVAILABLE.recording_availability(&unconfigured);
        assert!(unconfigured_available.slots[0].unconfigured);
        assert!(!unconfigured_available.slots[0].start);
        assert!(!unconfigured_available.slots[0].stop);
        assert!(unconfigured_available.slots[1].unconfigured);
        assert!(!unconfigured_available.slots[1].start);
        assert!(unconfigured_available.slots[1].stop);

        // A realized failure does not block retrying Start while desired is
        // off, nor Stop while desired is on; it remains visible on the row.
        let failed = recording_state(
            [false, true],
            [false, false],
            [
                Some(RecorderRealizedState::Failed),
                Some(RecorderRealizedState::Failed),
            ],
        );
        assert!(failed.slots[0].failed());
        assert!(failed.slots[1].failed());
        assert_eq!(
            AVAILABLE.resolve_recording(&failed, RecordingAction::Start(REC_1)),
            Ok(RecordingAction::Start(REC_1))
        );
        assert_eq!(
            AVAILABLE.resolve_recording(&failed, RecordingAction::Stop(REC_2)),
            Ok(RecordingAction::Stop(REC_2))
        );
        let failed_available = AVAILABLE.recording_availability(&failed);
        assert!(failed_available.slots[0].failed);
        assert!(failed_available.slots[0].start);
        assert!(!failed_available.slots[0].stop);
        assert!(failed_available.slots[1].failed);
        assert!(failed_available.slots[1].stop);

        let starting = recording_state(
            [true, false],
            [false, false],
            [
                Some(RecorderRealizedState::Starting),
                Some(RecorderRealizedState::Recording),
            ],
        );
        assert!(starting.slots[0].starting());
        assert!(starting.slots[1].recording());
        let availability = AVAILABLE.recording_availability(&starting);
        assert!(availability.slots[0].desired_active);
        assert!(availability.slots[0].stop);
        assert!(!availability.slots[0].start);
        assert!(!availability.slots[0].pending);
        assert_eq!(
            availability.slots[1].realized,
            Some(RecorderRealizedState::Recording)
        );

        let view = view_with([false, true], Vec::new(), Vec::new(), fixture_outputs());
        let from_view = RecordingState::from_view(
            &view,
            [true, false],
            [Some(RecorderRealizedState::Off), None],
        );
        assert_eq!(
            from_view.slot(REC_1),
            RecorderSlotState::new(false, true, Some(RecorderRealizedState::Off))
        );
        assert_eq!(
            from_view.slot(REC_2),
            RecorderSlotState::new(true, false, None)
        );
    }

    #[test]
    fn recording_payloads_map_exactly_and_stay_ordered() {
        assert_eq!(RecordingAction::Start(REC_1).recorder(), REC_1);
        assert_eq!(RecordingAction::Stop(REC_2).recorder(), REC_2);
        assert!(RecordingAction::Start(REC_1).starts());
        assert!(!RecordingAction::Stop(REC_2).starts());
        assert_eq!(RecordingAction::Start(REC_1).slot_index(), 0);
        assert_eq!(RecordingAction::Stop(REC_2).slot_index(), 1);
        assert_eq!(
            RecordingAction::Start(REC_1).command_payload(),
            CommandPayload::RecordStart { recorder: REC_1 }
        );
        assert_eq!(
            RecordingAction::Stop(REC_2).command_payload(),
            CommandPayload::RecordStop { recorder: REC_2 }
        );
        assert_eq!(
            OutputIntent::Recording(RecordingAction::Start(REC_1)).command_payload(None),
            Ok(CommandPayload::RecordStart { recorder: REC_1 })
        );
        assert_eq!(
            RecordingAction::Start(REC_1).permission(),
            ControlPermission::Transition
        );
        assert!(RecordingAction::Start(REC_1).is_ordered());
        assert!(OutputIntent::Recording(RecordingAction::Stop(REC_2)).is_ordered());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one action matrix across gates, pending and failures
    fn stream_gates_and_actions_cover_connection_roster_pending_and_failure_states() {
        let view = fixture_view();
        let workflow = streams_state();
        assert_eq!(
            AVAILABLE.resolve_stream(Some(&view), &workflow, StreamAction::Start(target(40))),
            Ok(StreamAction::Start(target(40)))
        );
        assert_eq!(
            AVAILABLE.resolve_stream(Some(&view), &workflow, StreamAction::Stop(target(40))),
            Err(OutputRefusal::StateDisallows)
        );
        assert_eq!(
            AVAILABLE.resolve_stream(Some(&view), &workflow, StreamAction::Stop(target(41))),
            Ok(StreamAction::Stop(target(41)))
        );
        assert_eq!(
            AVAILABLE.resolve_stream(Some(&view), &workflow, StreamAction::Start(target(41))),
            Err(OutputRefusal::StateDisallows)
        );
        assert_eq!(
            AVAILABLE.resolve_stream(Some(&view), &workflow, StreamAction::Retry(target(41))),
            Ok(StreamAction::Retry(target(41)))
        );
        assert_eq!(
            AVAILABLE.resolve_stream(Some(&view), &workflow, StreamAction::Retry(target(40))),
            Err(OutputRefusal::StreamNotStarted)
        );
        assert_eq!(
            AVAILABLE.resolve_stream(Some(&view), &workflow, StreamAction::Retry(target(99))),
            Err(OutputRefusal::UnknownStreamTarget(target(99)))
        );
        assert_eq!(
            AVAILABLE.resolve_stream(None, &workflow, StreamAction::Start(target(40))),
            Err(OutputRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            OutputGate {
                can_transition: false,
                ..AVAILABLE
            }
            .resolve_stream(Some(&view), &workflow, StreamAction::Start(target(40))),
            Err(OutputRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
        assert_eq!(
            gate(StudioConnectionStatus::Connecting).resolve_stream(
                Some(&view),
                &workflow,
                StreamAction::Start(target(40))
            ),
            Err(OutputRefusal::Session(Refusal::NotReady))
        );

        let pending_target = StreamWorkflowState::new(vec![target(40)], false, Vec::new());
        assert_eq!(
            AVAILABLE.resolve_stream(
                Some(&view),
                &pending_target,
                StreamAction::Start(target(40))
            ),
            Err(OutputRefusal::StreamPending)
        );
        assert_eq!(
            AVAILABLE.resolve_stream(
                Some(&view),
                &pending_target,
                StreamAction::Start(target(41))
            ),
            Err(OutputRefusal::StateDisallows)
        );
        assert_eq!(
            AVAILABLE.stream_row_availability(Some(&view), &pending_target, &view.streams[0]),
            StreamRowAvailability {
                start: false,
                stop: false,
                retry: false,
                edit: false,
                remove: false,
            }
        );

        // A failed target desired running still offers Stop and Retry, and a
        // failed target desired stopped offers Start: realized failure is
        // reported, not a hidden gate.
        let failed_view = view_with(
            [false, false],
            vec![
                stream_realized(40, "Primary", true, StreamRealizedState::Failed),
                stream_realized(41, "Backup", false, StreamRealizedState::Failed),
            ],
            vec![
                entry(40, "Primary", StreamTargetProtocol::Rtmp),
                entry(41, "Backup", StreamTargetProtocol::Srt),
            ],
            fixture_outputs(),
        );
        assert_eq!(
            AVAILABLE.resolve_stream(
                Some(&failed_view),
                &workflow,
                StreamAction::Stop(target(40))
            ),
            Ok(StreamAction::Stop(target(40)))
        );
        assert_eq!(
            AVAILABLE.resolve_stream(
                Some(&failed_view),
                &workflow,
                StreamAction::Retry(target(40))
            ),
            Ok(StreamAction::Retry(target(40)))
        );
        assert_eq!(
            AVAILABLE.resolve_stream(
                Some(&failed_view),
                &workflow,
                StreamAction::Start(target(41))
            ),
            Ok(StreamAction::Start(target(41)))
        );
        let row = AVAILABLE.stream_row_availability(
            Some(&failed_view),
            &workflow,
            &failed_view.streams[0],
        );
        assert_eq!(
            row,
            StreamRowAvailability {
                start: false,
                stop: true,
                retry: true,
                edit: false,
                remove: false,
            }
        );
        let stopped_row = AVAILABLE.stream_row_availability(
            Some(&failed_view),
            &workflow,
            &failed_view.streams[1],
        );
        assert_eq!(
            stopped_row,
            StreamRowAvailability {
                start: true,
                stop: false,
                retry: false,
                edit: true,
                remove: true,
            }
        );
        let cue_blocked = StreamWorkflowState::new(Vec::new(), false, vec![target(41)]);
        let cue_row = AVAILABLE.stream_row_availability(
            Some(&failed_view),
            &cue_blocked,
            &failed_view.streams[1],
        );
        assert!(cue_row.edit);
        assert!(!cue_row.remove);

        assert_eq!(
            StreamAction::for_stream(&view.streams[0]),
            StreamAction::Start(target(40))
        );
        assert_eq!(
            StreamAction::for_stream(&view.streams[1]),
            StreamAction::Stop(target(41))
        );
        assert_eq!(StreamAction::Retry(target(9)).target(), target(9));
        assert!(!StreamAction::Retry(target(9)).starts());
        assert!(StreamAction::Retry(target(9)).is_ordered());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one group action matrix across roster and pending states
    fn stream_group_gates_availability_and_actions_follow_roster_and_pending() {
        let mixed = fixture_view();
        let workflow = streams_state();
        for action in [StreamGroupAction::StartAll, StreamGroupAction::StopAll] {
            assert_eq!(
                AVAILABLE.resolve_stream_group(Some(&mixed), &workflow, action),
                Ok(action)
            );
        }
        assert_eq!(
            AVAILABLE.streaming_availability(Some(&mixed), &workflow),
            StreamingAvailability {
                start_all: true,
                stop_all: true,
            }
        );

        let all_running = view_with(
            [false, false],
            vec![stream(40, "Primary", true), stream(41, "Backup", true)],
            Vec::new(),
            fixture_outputs(),
        );
        assert_eq!(
            AVAILABLE.resolve_stream_group(
                Some(&all_running),
                &workflow,
                StreamGroupAction::StartAll
            ),
            Err(OutputRefusal::AllStreamsStarted)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_group(
                Some(&all_running),
                &workflow,
                StreamGroupAction::StopAll
            ),
            Ok(StreamGroupAction::StopAll)
        );
        assert_eq!(
            AVAILABLE.streaming_availability(Some(&all_running), &workflow),
            StreamingAvailability {
                start_all: false,
                stop_all: true,
            }
        );

        let all_stopped = view_with(
            [false, false],
            vec![stream(40, "Primary", false)],
            Vec::new(),
            fixture_outputs(),
        );
        assert_eq!(
            AVAILABLE.resolve_stream_group(
                Some(&all_stopped),
                &workflow,
                StreamGroupAction::StopAll
            ),
            Err(OutputRefusal::NoStreamsStarted)
        );

        let empty = view_with([false, false], Vec::new(), Vec::new(), fixture_outputs());
        assert_eq!(
            AVAILABLE.resolve_stream_group(Some(&empty), &workflow, StreamGroupAction::StartAll),
            Err(OutputRefusal::NoStreamTargets)
        );
        assert_eq!(
            AVAILABLE.streaming_availability(Some(&empty), &workflow),
            StreamingAvailability {
                start_all: false,
                stop_all: false,
            }
        );

        let group_pending = StreamWorkflowState::new(Vec::new(), true, Vec::new());
        assert_eq!(
            AVAILABLE.resolve_stream_group(
                Some(&mixed),
                &group_pending,
                StreamGroupAction::StartAll
            ),
            Err(OutputRefusal::StreamGroupPending)
        );
        // A per-target pending command does not block the group.
        let target_pending = StreamWorkflowState::new(vec![target(40)], false, Vec::new());
        assert_eq!(
            AVAILABLE.resolve_stream_group(
                Some(&mixed),
                &target_pending,
                StreamGroupAction::StopAll
            ),
            Ok(StreamGroupAction::StopAll)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_group(None, &workflow, StreamGroupAction::StopAll),
            Err(OutputRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            OutputGate {
                can_transition: false,
                ..AVAILABLE
            }
            .resolve_stream_group(Some(&mixed), &workflow, StreamGroupAction::StopAll),
            Err(OutputRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one validation matrix across add, edit and remove
    fn stream_target_edit_and_remove_cover_gates_pending_invalid_and_unknown() {
        let view = fixture_view();
        let workflow = streams_state();
        let valid_config = config("New", StreamTargetProtocol::Rtmp, wire_output(1));
        let set_new = StreamTargetIntent::Set {
            target: target(42),
            config: Box::new(valid_config.clone()),
            stream_key: SecretEdit::Set(SECRET.into()),
            srt_passphrase: SecretEdit::Keep,
        };
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&view), &workflow, set_new.clone()),
            Ok(set_new.clone())
        );
        assert_eq!(
            OutputGate {
                can_edit_project: false,
                ..AVAILABLE
            }
            .resolve_stream_target(Some(&view), &workflow, set_new.clone()),
            Err(OutputRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert_eq!(
            gate(StudioConnectionStatus::Disconnected).resolve_stream_target(
                Some(&view),
                &workflow,
                set_new.clone()
            ),
            Err(OutputRefusal::Session(Refusal::NoConnection))
        );
        assert_eq!(
            OutputGate {
                can_edit_project: false,
                ..AVAILABLE
            }
            .resolve_stream_target(None, &workflow, set_new.clone()),
            Err(OutputRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert_eq!(
            AVAILABLE.with_project_locked(true).resolve_stream_target(
                Some(&view),
                &workflow,
                set_new.clone()
            ),
            Err(OutputRefusal::ProjectLocked)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target(None, &workflow, set_new.clone()),
            Err(OutputRefusal::Session(Refusal::NotSynchronized))
        );

        // Editing an existing destination: pending, running, unchanged and
        // validation all act in the operator's fix order.
        let edit_existing = StreamTargetIntent::Set {
            target: target(40),
            config: Box::new(config(
                "Renamed",
                StreamTargetProtocol::Rtmp,
                wire_output(1),
            )),
            stream_key: SecretEdit::Keep,
            srt_passphrase: SecretEdit::Keep,
        };
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&view), &workflow, edit_existing.clone()),
            Ok(edit_existing.clone())
        );
        let pending_target = StreamWorkflowState::new(vec![target(40)], false, Vec::new());
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&view), &pending_target, edit_existing.clone()),
            Err(OutputRefusal::StreamPending)
        );
        let running_view = view_with(
            [false, false],
            vec![stream(40, "Primary", true), stream(41, "Backup", false)],
            view.stream_targets.clone(),
            fixture_outputs(),
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&running_view), &workflow, edit_existing.clone()),
            Err(OutputRefusal::StreamRunning)
        );
        let unchanged = StreamTargetIntent::Set {
            target: target(40),
            config: Box::new(view.stream_target(target(40).get()).unwrap().config.clone()),
            stream_key: SecretEdit::Keep,
            srt_passphrase: SecretEdit::Keep,
        };
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&view), &workflow, unchanged),
            Err(OutputRefusal::StreamUnchanged)
        );

        // Add invariants: no outputs, full roster, colliding stream id.
        let no_outputs = view_with([false, false], Vec::new(), Vec::new(), Vec::new());
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&no_outputs), &workflow, set_new.clone()),
            Err(OutputRefusal::StreamNoOutputs)
        );
        let full_targets = (1..=MAX_STREAM_TARGETS as u128)
            .map(|value| entry(value, &format!("T{value}"), StreamTargetProtocol::Rtmp))
            .collect::<Vec<_>>();
        let full = view_with([false, false], Vec::new(), full_targets, fixture_outputs());
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&full), &workflow, set_new.clone()),
            Err(OutputRefusal::StreamTargetsFull)
        );
        let collision = StreamTargetIntent::Set {
            target: target(40),
            config: Box::new(valid_config.clone()),
            stream_key: SecretEdit::Set(SECRET.into()),
            srt_passphrase: SecretEdit::Keep,
        };
        let roster_only = view_with(
            [false, false],
            vec![stream(40, "Primary", false)],
            Vec::new(),
            fixture_outputs(),
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&roster_only), &workflow, collision),
            Err(OutputRefusal::StreamPending)
        );

        // Invalid config, unknown output, duplicate name, bad key/passphrase.
        let invalid_config = StreamTargetConfig {
            video_bitrate_kbps: 0,
            ..valid_config.clone()
        };
        assert_eq!(
            AVAILABLE.resolve_stream_target(
                Some(&view),
                &workflow,
                StreamTargetIntent::Set {
                    target: target(42),
                    config: Box::new(invalid_config),
                    stream_key: SecretEdit::Set(SECRET.into()),
                    srt_passphrase: SecretEdit::Keep,
                }
            ),
            Err(OutputRefusal::InvalidStreamConfig)
        );
        let missing_output = config("New", StreamTargetProtocol::Rtmp, wire_output(9));
        assert_eq!(
            AVAILABLE.resolve_stream_target(
                Some(&view),
                &workflow,
                StreamTargetIntent::Set {
                    target: target(42),
                    config: Box::new(missing_output),
                    stream_key: SecretEdit::Set(SECRET.into()),
                    srt_passphrase: SecretEdit::Keep,
                }
            ),
            Err(OutputRefusal::UnknownOutput(wire_output(9)))
        );
        let duplicate_name = config("primary", StreamTargetProtocol::Rtmp, wire_output(1));
        assert_eq!(
            AVAILABLE.resolve_stream_target(
                Some(&view),
                &workflow,
                StreamTargetIntent::Set {
                    target: target(42),
                    config: Box::new(duplicate_name),
                    stream_key: SecretEdit::Set(SECRET.into()),
                    srt_passphrase: SecretEdit::Keep,
                }
            ),
            Err(OutputRefusal::StreamNameTaken)
        );
        for bad_key in [
            SecretEdit::Keep,
            SecretEdit::Clear,
            SecretEdit::Set("bad key".into()),
            SecretEdit::Set("abc".into()),
            SecretEdit::Set("has/slash".into()),
            SecretEdit::Set("***".into()),
        ] {
            assert_eq!(
                AVAILABLE.resolve_stream_target(
                    Some(&view),
                    &workflow,
                    StreamTargetIntent::Set {
                        target: target(42),
                        config: Box::new(valid_config.clone()),
                        stream_key: bad_key,
                        srt_passphrase: SecretEdit::Keep,
                    }
                ),
                Err(OutputRefusal::InvalidStreamKey)
            );
        }
        let srt_config = config("Srt new", StreamTargetProtocol::Srt, wire_output(1));
        assert_eq!(
            AVAILABLE.resolve_stream_target(
                Some(&view),
                &workflow,
                StreamTargetIntent::Set {
                    target: target(42),
                    config: Box::new(srt_config.clone()),
                    stream_key: SecretEdit::Set("key&bad".into()),
                    srt_passphrase: SecretEdit::Keep,
                }
            ),
            Err(OutputRefusal::InvalidStreamKey)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target(
                Some(&view),
                &workflow,
                StreamTargetIntent::Set {
                    target: target(42),
                    config: Box::new(srt_config.clone()),
                    stream_key: SecretEdit::Set(SECRET.into()),
                    srt_passphrase: SecretEdit::Set("short".into()),
                }
            ),
            Err(OutputRefusal::InvalidSrtPassphrase)
        );
        assert!(
            AVAILABLE
                .resolve_stream_target(
                    Some(&view),
                    &workflow,
                    StreamTargetIntent::Set {
                        target: target(42),
                        config: Box::new(srt_config.clone()),
                        stream_key: SecretEdit::Set(SECRET.into()),
                        srt_passphrase: SecretEdit::Set(PASSPHRASE.into()),
                    }
                )
                .is_ok()
        );
        let hls_config = config("Hls new", StreamTargetProtocol::Hls, wire_output(1));
        assert!(
            AVAILABLE
                .resolve_stream_target(
                    Some(&view),
                    &workflow,
                    StreamTargetIntent::Set {
                        target: target(42),
                        config: Box::new(hls_config.clone()),
                        stream_key: SecretEdit::Keep,
                        srt_passphrase: SecretEdit::Keep,
                    }
                )
                .is_ok()
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target(
                Some(&view),
                &workflow,
                StreamTargetIntent::Set {
                    target: target(42),
                    config: Box::new(hls_config),
                    stream_key: SecretEdit::Set(SECRET.into()),
                    srt_passphrase: SecretEdit::Keep,
                }
            ),
            Err(OutputRefusal::InvalidStreamKey)
        );
        // Switching a keyed destination to HLS requires clearing its key.
        let switch_to_hls = StreamTargetIntent::Set {
            target: target(40),
            config: Box::new(config(
                "Primary HLS",
                StreamTargetProtocol::Hls,
                wire_output(1),
            )),
            stream_key: SecretEdit::Keep,
            srt_passphrase: SecretEdit::Keep,
        };
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&view), &workflow, switch_to_hls),
            Err(OutputRefusal::InvalidStreamKey)
        );
        let switch_to_hls_clear = StreamTargetIntent::Set {
            target: target(40),
            config: Box::new(config(
                "Primary HLS",
                StreamTargetProtocol::Hls,
                wire_output(1),
            )),
            stream_key: SecretEdit::Clear,
            srt_passphrase: SecretEdit::Keep,
        };
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&view), &workflow, switch_to_hls_clear.clone()),
            Ok(switch_to_hls_clear)
        );

        // Removal: pending, missing settings, running and cue usage gates.
        let remove = StreamTargetIntent::Remove { target: target(40) };
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&view), &workflow, remove.clone()),
            Ok(remove.clone())
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&view), &pending_target, remove.clone()),
            Err(OutputRefusal::StreamPending)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target(
                Some(&view),
                &workflow,
                StreamTargetIntent::Remove { target: target(99) }
            ),
            Err(OutputRefusal::StreamNoConfig)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&running_view), &workflow, remove.clone()),
            Err(OutputRefusal::StreamRunning)
        );
        let cue = StreamWorkflowState::new(Vec::new(), false, vec![target(40)]);
        assert_eq!(
            AVAILABLE.resolve_stream_target(Some(&view), &cue, remove),
            Err(OutputRefusal::StreamInCue)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // exact payload table for every output intent family
    fn stream_payloads_map_exactly_and_validate_stale_views() {
        let view = fixture_view();
        assert_eq!(
            StreamAction::Start(target(40)).command_payload(),
            CommandPayload::StreamStart { target: target(40) }
        );
        assert_eq!(
            StreamAction::Stop(target(41)).command_payload(),
            CommandPayload::StreamStop { target: target(41) }
        );
        assert_eq!(
            StreamAction::Retry(target(41)).command_payload(),
            CommandPayload::StreamRetry { target: target(41) }
        );
        assert_eq!(
            StreamGroupAction::StartAll.command_payload(),
            CommandPayload::StreamStartAll
        );
        assert_eq!(
            StreamGroupAction::StopAll.command_payload(),
            CommandPayload::StreamStopAll
        );
        assert_eq!(
            OutputIntent::Stream(StreamAction::Start(target(40))).command_payload(Some(&view)),
            Ok(CommandPayload::StreamStart { target: target(40) })
        );
        assert_eq!(
            OutputIntent::Stream(StreamAction::Stop(target(41))).command_payload(None),
            Err(OutputRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            OutputIntent::Stream(StreamAction::Start(target(99))).command_payload(Some(&view)),
            Err(OutputRefusal::UnknownStreamTarget(target(99)))
        );
        assert_eq!(
            OutputIntent::StreamGroup(StreamGroupAction::StartAll).command_payload(Some(&view)),
            Ok(CommandPayload::StreamStartAll)
        );
        let empty = view_with([false, false], Vec::new(), Vec::new(), fixture_outputs());
        assert_eq!(
            OutputIntent::StreamGroup(StreamGroupAction::StopAll).command_payload(Some(&empty)),
            Err(OutputRefusal::NoStreamTargets)
        );
        assert_eq!(
            OutputIntent::StreamGroup(StreamGroupAction::StopAll).command_payload(None),
            Err(OutputRefusal::Session(Refusal::NotSynchronized))
        );

        let config = config("Edited", StreamTargetProtocol::Rtmp, wire_output(1));
        let set = StreamTargetIntent::Set {
            target: target(40),
            config: Box::new(config.clone()),
            stream_key: SecretEdit::Set(SECRET.into()),
            srt_passphrase: SecretEdit::Keep,
        };
        let expected = CommandPayload::SetStreamTarget {
            target: target(40),
            config: Box::new(config.clone()),
            stream_key: SecretEdit::Set(SECRET.into()),
            srt_passphrase: SecretEdit::Keep,
            position: None,
        };
        assert_eq!(set.clone().command_payload(), expected);
        let output_intent = OutputIntent::SetStreamTarget {
            target: target(40),
            config: Box::new(config.clone()),
            stream_key: SecretEdit::Set(SECRET.into()),
            srt_passphrase: SecretEdit::Keep,
        };
        assert_eq!(
            output_intent.clone().command_payload(Some(&view)),
            Ok(expected.clone())
        );
        assert_eq!(
            output_intent.command_payload(None),
            Err(OutputRefusal::Session(Refusal::NotSynchronized))
        );
        let debug = format!("{set:?}");
        assert!(!debug.contains(SECRET));
        assert!(debug.contains("Set(\"***\")"));
        let missing_output = OutputIntent::SetStreamTarget {
            target: target(40),
            config: Box::new(config),
            stream_key: SecretEdit::Keep,
            srt_passphrase: SecretEdit::Keep,
        };
        let missing_view = view_with(
            [false, false],
            view.streams.clone(),
            view.stream_targets.clone(),
            vec![fixture_outputs()[1].clone()],
        );
        assert_eq!(
            missing_output.command_payload(Some(&missing_view)),
            Err(OutputRefusal::UnknownOutput(wire_output(1)))
        );
        let remove = StreamTargetIntent::Remove { target: target(40) };
        assert_eq!(
            remove.command_payload(),
            CommandPayload::RemoveStreamTarget { target: target(40) }
        );
        assert_eq!(
            OutputIntent::RemoveStreamTarget { target: target(40) }.command_payload(Some(&view)),
            Ok(CommandPayload::RemoveStreamTarget { target: target(40) })
        );
        assert_eq!(
            OutputIntent::RemoveStreamTarget { target: target(40) }.command_payload(None),
            Err(OutputRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            OutputIntent::RemoveStreamTarget { target: target(99) }.command_payload(Some(&view)),
            Err(OutputRefusal::UnknownStreamTarget(target(99)))
        );
        // The worker resolves removal against the roster too, even before
        // destination settings synchronize.
        let roster_only = view_with(
            [false, false],
            vec![stream(40, "Primary", false)],
            Vec::new(),
            fixture_outputs(),
        );
        assert_eq!(
            OutputIntent::RemoveStreamTarget { target: target(40) }
                .command_payload(Some(&roster_only)),
            Ok(CommandPayload::RemoveStreamTarget { target: target(40) })
        );
    }

    #[test]
    fn output_intents_preserve_deterministic_order_and_never_coalesce() {
        let view = fixture_view();
        let workflow = streams_state();
        let config = config("New", StreamTargetProtocol::Rtmp, wire_output(1));
        let sequence = vec![
            OutputIntent::Recording(RecordingAction::Start(REC_1)),
            OutputIntent::Recording(RecordingAction::Start(REC_1)),
            OutputIntent::Recording(RecordingAction::Stop(REC_1)),
            OutputIntent::Stream(StreamAction::Start(target(40))),
            OutputIntent::Stream(StreamAction::Start(target(40))),
            OutputIntent::Stream(StreamAction::Stop(target(40))),
            OutputIntent::Stream(StreamAction::Retry(target(41))),
            OutputIntent::StreamGroup(StreamGroupAction::StartAll),
            OutputIntent::StreamGroup(StreamGroupAction::StopAll),
            OutputIntent::StreamGroup(StreamGroupAction::StopAll),
            OutputIntent::SetStreamTarget {
                target: target(42),
                config: Box::new(config.clone()),
                stream_key: SecretEdit::Set(SECRET.into()),
                srt_passphrase: SecretEdit::Keep,
            },
            OutputIntent::SetStreamTarget {
                target: target(42),
                config: Box::new(config),
                stream_key: SecretEdit::Keep,
                srt_passphrase: SecretEdit::Keep,
            },
            OutputIntent::RemoveStreamTarget { target: target(42) },
        ];
        for intent in &sequence {
            assert!(intent.is_ordered());
            assert_eq!(
                intent.permission(),
                match intent {
                    OutputIntent::Recording(_)
                    | OutputIntent::Stream(_)
                    | OutputIntent::StreamGroup(_) => ControlPermission::Transition,
                    OutputIntent::SetStreamTarget { .. }
                    | OutputIntent::RemoveStreamTarget { .. } => ControlPermission::EditProject,
                }
            );
        }
        let mut queue = PendingQueue::new(sequence.len() + 4);
        for intent in &sequence {
            assert_eq!(queue.push_with(intent.clone(), coalesce_adjacent), Ok(()));
        }
        assert_eq!(queue.len(), sequence.len());
        assert_eq!(queue.iter().cloned().collect::<Vec<_>>(), sequence);
        // Direct adjacent checks never mutate the tail.
        let mut tail = sequence[0].clone();
        for incoming in &sequence {
            let before = tail.clone();
            assert!(!coalesce_adjacent(&mut tail, incoming));
            assert_eq!(tail, before);
        }
        // Saturation is typed and lossless instead of silently dropping an
        // ordered output command.
        let mut saturated = PendingQueue::new(1);
        assert_eq!(
            saturated.push_with(sequence[0].clone(), coalesce_adjacent),
            Ok(())
        );
        assert_eq!(
            saturated.push_with(sequence[1].clone(), coalesce_adjacent),
            Err(QueueFull)
        );
        assert_eq!(saturated.len(), 1);

        // Both gates resolve the identical fixture deterministically.
        assert_eq!(
            AVAILABLE.resolve_recording(
                &recording_state([false, false], [false, false], [None; 2]),
                RecordingAction::Start(REC_1)
            ),
            Ok(RecordingAction::Start(REC_1))
        );
        assert_eq!(
            AVAILABLE.resolve_stream_group(Some(&view), &workflow, StreamGroupAction::StopAll),
            Ok(StreamGroupAction::StopAll)
        );
    }

    #[test]
    fn pending_output_state_projects_ordered_payloads() {
        let payloads = [
            CommandPayload::StreamStart { target: target(41) },
            CommandPayload::RecordStop { recorder: REC_2 },
            CommandPayload::StreamStartAll,
            CommandPayload::SetStreamTarget {
                target: target(40),
                config: Box::new(config("New", StreamTargetProtocol::Rtmp, wire_output(1))),
                stream_key: SecretEdit::Keep,
                srt_passphrase: SecretEdit::Keep,
                position: None,
            },
            CommandPayload::StreamStart { target: target(41) },
            CommandPayload::RecordStart { recorder: REC_1 },
            CommandPayload::RemoveStreamTarget { target: target(42) },
            CommandPayload::Cut,
        ];
        let state = PendingOutputState::from_payloads(payloads.iter());
        assert_eq!(state.recording_pending, [true, true]);
        assert_eq!(
            state.stream_pending_targets,
            vec![target(41), target(40), target(42)]
        );
        assert!(state.stream_group_pending);
        assert_eq!(
            PendingOutputState::from_payloads(core::iter::empty::<&CommandPayload>()),
            PendingOutputState::default()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one matrix over roster, group and retry helpers
    fn stream_roster_and_retry_helpers_use_the_explicit_roster() {
        let view = view_with(
            [false, false],
            vec![stream(10, "View", false)],
            vec![entry(20, "Configured", StreamTargetProtocol::Rtmp)],
            fixture_outputs(),
        );
        let roster = vec![stream(30, "Roster", true)];
        let pending = [target(40)];
        assert_eq!(
            known_stream_target_ids(&roster, Some(&view), &pending),
            vec![
                NonZeroU128::new(20).unwrap(),
                NonZeroU128::new(30).unwrap(),
                NonZeroU128::new(40).unwrap(),
            ]
        );
        assert_eq!(
            next_stream_target_id(&roster, Some(&view), &pending),
            Some(target(41))
        );
        assert!(stream_target_id_is_known(
            &roster,
            Some(&view),
            &pending,
            target(30)
        ));
        assert!(stream_target_id_is_known(
            &roster,
            Some(&view),
            &pending,
            target(20)
        ));
        assert!(stream_target_id_is_known(
            &roster,
            Some(&view),
            &pending,
            target(40)
        ));
        assert!(!stream_target_id_is_known(
            &roster,
            Some(&view),
            &pending,
            target(10)
        ));
        assert_eq!(
            other_stream_target_names(&roster, Some(&view), target(30)),
            vec!["Configured".to_owned()]
        );

        let workflow = streams_state();
        assert_eq!(
            AVAILABLE.resolve_stream_in_roster(
                Some(&roster),
                &workflow,
                StreamAction::Start(target(30))
            ),
            Err(OutputRefusal::StateDisallows)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_in_roster(
                Some(&roster),
                &workflow,
                StreamAction::Stop(target(30))
            ),
            Ok(StreamAction::Stop(target(30)))
        );
        assert_eq!(
            AVAILABLE.resolve_stream_in_roster(
                Some(&roster),
                &workflow,
                StreamAction::Start(target(10))
            ),
            Err(OutputRefusal::UnknownStreamTarget(target(10)))
        );
        assert_eq!(
            AVAILABLE.resolve_stream_group_in_roster(
                Some(&[]),
                &workflow,
                StreamGroupAction::StartAll
            ),
            Err(OutputRefusal::NoStreamTargets)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_group_in_roster(
                Some(&roster),
                &workflow,
                StreamGroupAction::StopAll
            ),
            Ok(StreamGroupAction::StopAll)
        );

        let pending_workflow = StreamWorkflowState::new(vec![target(30)], false, Vec::new());
        assert_eq!(
            pending_workflow.retry_refusal(target(30), true),
            Some(OutputRefusal::StreamPending)
        );
        assert_eq!(
            pending_workflow.retry_refusal(target(31), false),
            Some(OutputRefusal::StreamNotStarted)
        );
        assert_eq!(pending_workflow.retry_refusal(target(31), true), None);
    }

    #[test]
    fn stream_target_edit_add_helpers_use_explicit_roster_and_view_rules() {
        let view = fixture_view();
        let roster = view.streams.clone();
        let workflow = streams_state();
        assert_eq!(
            AVAILABLE.resolve_stream_target_add(Some(&view), &roster, &workflow),
            Ok(())
        );
        let no_outputs = view_with(
            [false, false],
            roster.clone(),
            view.stream_targets.clone(),
            Vec::new(),
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target_add(Some(&no_outputs), &roster, &workflow),
            Err(OutputRefusal::StreamNoOutputs)
        );
        let four_targets = (1..=4)
            .map(|value| entry(value, &format!("T{value}"), StreamTargetProtocol::Rtmp))
            .collect::<Vec<_>>();
        let four_view = view_with([false, false], Vec::new(), four_targets, fixture_outputs());
        assert_eq!(
            AVAILABLE.resolve_stream_target_add(Some(&four_view), &[], &workflow),
            Ok(())
        );
        let extra_roster = vec![stream(9, "Extra", false)];
        assert_eq!(
            AVAILABLE.resolve_stream_target_add(Some(&four_view), &extra_roster, &workflow),
            Err(OutputRefusal::StreamTargetsFull)
        );
        let pending_full = StreamWorkflowState::new(vec![target(9)], false, Vec::new());
        assert_eq!(
            AVAILABLE.resolve_stream_target_add(Some(&four_view), &[], &pending_full),
            Err(OutputRefusal::StreamTargetsFull)
        );
        assert_eq!(
            AVAILABLE
                .with_project_locked(true)
                .resolve_stream_target_add(Some(&view), &roster, &workflow),
            Err(OutputRefusal::ProjectLocked)
        );

        assert_eq!(
            AVAILABLE.resolve_stream_target_edit(Some(&view), &roster, &workflow, target(40)),
            Ok(())
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target_edit(Some(&view), &roster, &workflow, target(41)),
            Err(OutputRefusal::StreamRunning)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target_edit(Some(&view), &roster, &workflow, target(99)),
            Err(OutputRefusal::StreamNoConfig)
        );
        let roster_running = vec![stream(40, "Primary", true)];
        let view_stopped = view_with(
            [false, false],
            vec![stream(40, "Primary", false)],
            view.stream_targets.clone(),
            fixture_outputs(),
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target_edit(
                Some(&view_stopped),
                &roster_running,
                &workflow,
                target(40)
            ),
            Err(OutputRefusal::StreamRunning)
        );
        let pending = StreamWorkflowState::new(vec![target(40)], false, Vec::new());
        assert_eq!(
            AVAILABLE.resolve_stream_target_edit(Some(&view), &roster, &pending, target(40)),
            Err(OutputRefusal::StreamPending)
        );
        let cue = StreamWorkflowState::new(Vec::new(), false, vec![target(40)]);
        assert_eq!(
            AVAILABLE.resolve_stream_target_remove(Some(&view), &roster, &cue, target(40)),
            Err(OutputRefusal::StreamInCue)
        );
        assert_eq!(
            AVAILABLE.resolve_stream_target_remove(Some(&view), &roster, &workflow, target(40)),
            Ok(())
        );
    }

    #[test]
    fn stream_target_form_helpers_preserve_key_endpoint_and_unchanged_rules() {
        let original = config("Primary", StreamTargetProtocol::Rtmp, wire_output(1));
        assert!(stream_target_is_unchanged(
            Some(&original),
            &original,
            &SecretEdit::Keep,
            &SecretEdit::Keep
        ));
        let changed = config("Renamed", StreamTargetProtocol::Rtmp, wire_output(1));
        assert!(!stream_target_is_unchanged(
            Some(&original),
            &changed,
            &SecretEdit::Keep,
            &SecretEdit::Keep
        ));
        assert!(!stream_target_is_unchanged(
            Some(&original),
            &original,
            &SecretEdit::Set(SECRET.into()),
            &SecretEdit::Keep
        ));
        assert!(!stream_target_is_unchanged(
            None,
            &original,
            &SecretEdit::Keep,
            &SecretEdit::Keep
        ));

        assert_eq!(stream_key_problem(StreamTargetProtocol::Rtmp, "abcd"), None);
        assert_eq!(
            stream_key_problem(StreamTargetProtocol::Rtmp, "abc"),
            Some(StreamKeyProblem::Chars)
        );
        assert_eq!(
            stream_key_problem(StreamTargetProtocol::Rtmp, "a/bc"),
            Some(StreamKeyProblem::Chars)
        );
        assert_eq!(
            stream_key_problem(StreamTargetProtocol::Rtmp, "***"),
            Some(StreamKeyProblem::Chars)
        );
        assert_eq!(stream_key_problem(StreamTargetProtocol::Rtmp, "ab&d"), None);
        assert_eq!(
            stream_key_problem(StreamTargetProtocol::Srt, "ab&d"),
            Some(StreamKeyProblem::SrtSeparator)
        );

        assert_eq!(
            stream_endpoint_problem(StreamTargetProtocol::Rtmp, "ingest.example/live"),
            None
        );
        assert_eq!(
            stream_endpoint_problem(StreamTargetProtocol::Rtmp, "ingest.example"),
            Some(Msg::StreamErrEndpointApp)
        );
        assert_eq!(
            stream_endpoint_problem(StreamTargetProtocol::Rtmp, "rtmp://x/live"),
            Some(Msg::StreamErrEndpointScheme)
        );
        assert_eq!(
            stream_endpoint_problem(StreamTargetProtocol::Srt, "x:9000/app"),
            Some(Msg::StreamErrEndpointSrtPath)
        );
        assert_eq!(
            stream_endpoint_problem(StreamTargetProtocol::Hls, "var/hls"),
            Some(Msg::StreamErrEndpointAbsolute)
        );
        assert_eq!(
            stream_endpoint_problem(StreamTargetProtocol::Omt, "0.0.0.0:0"),
            Some(Msg::StreamErrEndpointPort)
        );
        assert_eq!(
            stream_endpoint_problem(StreamTargetProtocol::Rtmp, ""),
            Some(Msg::StreamErrEndpointEmpty)
        );
    }
    #[test]
    fn stream_actions_groups_and_cue_targets_follow_pending_state() {
        let roster = vec![stream(1, "One", true), stream(2, "Two", false)];
        let ready = OutputGate {
            connection_status: StudioConnectionStatus::Ready,
            has_view: true,
            can_transition: true,
            can_edit_project: true,
            project_locked: false,
        };
        let workflow = StreamWorkflowState::default();
        assert_eq!(
            stream_action(ready, &roster, &workflow, StreamAction::Retry(target(1))),
            Some(StreamAction::Retry(target(1)))
        );
        assert_eq!(
            stream_action(ready, &roster, &workflow, StreamAction::Retry(target(2))),
            None
        );
        assert_eq!(
            retry_unavailable_reason(ready, &workflow, &roster[1], "fallback"),
            Msg::ReasonStreamNotStarted.en()
        );
        let pending = StreamWorkflowState::new(vec![target(1)], false, Vec::new());
        assert_eq!(
            stream_action(ready, &roster, &pending, StreamAction::Retry(target(1))),
            None
        );
        assert_eq!(
            retry_unavailable_reason(ready, &pending, &roster[0], "fallback"),
            Msg::ReasonStreamPending.en()
        );
        assert_eq!(
            stream_unavailable_reason(ready, &pending, &roster[0], "fallback"),
            Msg::ReasonStreamPending.en()
        );
        assert_eq!(
            stream_unavailable_reason(ready, &workflow, &roster[0], "fallback"),
            "fallback"
        );
        let refused = OutputGate {
            can_transition: false,
            ..ready
        };
        assert_eq!(
            retry_unavailable_reason(refused, &pending, &roster[0], "fallback"),
            "fallback"
        );
        assert_eq!(
            stream_group_action(ready, &roster, &workflow, StreamGroupAction::StartAll),
            Some(StreamGroupAction::StartAll)
        );
        let all_running = vec![stream(1, "One", true), stream(2, "Two", true)];
        assert_eq!(
            stream_group_unavailable_reason(
                ready,
                &all_running,
                &workflow,
                StreamGroupAction::StartAll
            ),
            Some(Msg::ReasonAllStreamsStarted.en())
        );
        let group_pending = StreamWorkflowState::new(Vec::new(), true, Vec::new());
        assert_eq!(
            stream_group_unavailable_reason(
                ready,
                &roster,
                &group_pending,
                StreamGroupAction::StartAll
            ),
            Some(Msg::ReasonStreamGroupPending.en())
        );
        let cue_lists = vec![fm_protocol::CueListStatus {
            id: 1,
            spec: fm_protocol::CueListSpec {
                name: "List".into(),
                cues: vec![
                    fm_protocol::WireCue {
                        id: 1,
                        name: "One".into(),
                        auto_follow: false,
                        actions: vec![WireCueAction::Stream {
                            target: target(9),
                            start: true,
                        }],
                    },
                    fm_protocol::WireCue {
                        id: 2,
                        name: "Two".into(),
                        auto_follow: false,
                        actions: vec![WireCueAction::Stream {
                            target: target(9),
                            start: false,
                        }],
                    },
                ],
            },
            state: fm_protocol::CueRunStatus::default(),
        }];
        assert_eq!(stream_cue_targets(&cue_lists), vec![target(9)]);
    }
}
