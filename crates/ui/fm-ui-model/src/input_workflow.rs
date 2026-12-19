//! Pure input workflow state.
//!
//! This module owns the toolkit-free input catalogue, lifecycle and operator
//! intents shared by the current egui shell and the upcoming Rune shell. It
//! never reads a window, draws a widget or dispatches a command: callers
//! reduce one replicated view plus pending-input state, resolve an accepted
//! [`InputIntent`] through [`InputGate`] and convert it into its exact
//! protocol payload (or dispatch it as a non-command request).
//!
//! The slice mirrors the authority's split:
//!
//! * catalogue and lifecycle edits (`Move`, `Rename`, `Add`, `Remove`,
//!   `Lifecycle`, video delay, alias-effect edits, screen-capture pick and
//!   device inventories) need `edit_project`, honour the project padlock
//!   and, where the authority does, the input's own padlock;
//! * freeze and paged navigation are `transition` controls;
//! * capture still and alias-effect reads use the preview permission, as the
//!   current bank menu does;
//! * the thumbnail subscription needs only a ready, synchronized connection.
//!
//! Ordered commands stay ordered. Only adjacent replaceable values coalesce:
//! repeated video-delay updates of one input (latest wins), the thumbnail
//! subscription toggle, and repeated identical device-inventory requests.
//! The policy lives here so both renderers and the worker queue agree.

use core::num::NonZeroU128;
use std::collections::BTreeSet;

use fm_protocol::{
    CaptureInputConfig, CommandPayload, ImageInputConfig, ImportItemSpec, InputCategoryStatus,
    InputLifecycleOperation, InputLifecycleStatus, InputOfflineReason, LiveInputSource,
    MAX_BATCH_IMPORT_ITEMS, MAX_INPUT_CATEGORIES, MAX_INPUT_CATEGORY_NAME_BYTES,
    MAX_INPUT_SOURCE_BYTES, MAX_LIST_ITEMS, MAX_PAGED_PAGES, MAX_SCENE_LAYER_EFFECTS,
    MAX_SOURCE_CROP_SIDE, MAX_WIRE_INPUT_VIDEO_DELAY_FRAMES, MediaListOperation,
    MonitorFrameOrigin, MonitorTap, NetworkStreamConfig, PagedNavigation, ScreenCaptureConfig,
    SlideshowConfig, SystemAudioConfig, WireGeneratorVideo, WireInputId, WireInputSource,
    WireLayerCrop, WireLayerEffect, WireLayerMask,
};
use fm_types::{InputId, MAX_INPUT_NAME_BYTES};

use crate::i18n::{Arg, Locale, Msg};
use crate::input_catalogue::{DEFAULT_SOLID_COLOUR, InputColour};
use crate::monitor_presentation::{FrameFacts, picture_visible};
use crate::screen_capture_workflow::ScreenCaptureDraft;
use crate::switching::{
    ControlGate, ControlPermission, Refusal, SessionPermissions, StudioConnectionStatus,
};
use crate::system_audio_workflow::SystemAudioDraft;
use crate::{ClientView, EditLocks, ManualTransitionStatus, SwitcherState};

/// Most inputs one show may hold.
pub const MAX_LIVE_INPUTS: usize = MAX_LIST_ITEMS;

/// One-step input reorder direction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputMoveDirection {
    /// Move the input one position toward the front of the bank.
    Up,
    /// Move the input one position toward the end of the bank.
    Down,
}

/// Why removing or closing one input is refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputUsage {
    OnProgram,
    OnPreview,
    InTransition,
    StingerMedia,
    OverlayOnAir,
    OverlayQueued,
}

impl InputUsage {
    /// The typed message key for this usage reason.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::OnProgram => Msg::ReasonOnProgram,
            Self::OnPreview => Msg::ReasonOnPreview,
            Self::InTransition => Msg::ReasonInTransition,
            Self::StingerMedia => Msg::ReasonStingerMedia,
            Self::OverlayOnAir => Msg::ReasonOverlayOnAir,
            Self::OverlayQueued => Msg::ReasonOverlayQueued,
        }
    }
}

/// Why an input workflow control or intent is unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputRefusal {
    /// Connection, synchronization or permission gate from the shared
    /// switching gate.
    Session(Refusal),
    /// Project-wide edits are refused while the project padlock is engaged.
    ProjectLocked,
    /// The edited input has its own padlock engaged.
    InputLocked,
    /// Moving this input would move a locked neighbour.
    NeighbourLocked,
    /// The input is already first in the bank.
    InputFirst,
    /// The input is already last in the bank.
    InputLast,
    /// The show is at its input limit.
    InputLimit,
    /// The addressed input is not in the replicated view.
    UnknownInput(InputId),
    /// A fresh input identifier is already in use.
    DuplicateInput(InputId),
    /// An input is still referenced on air or by a configured output.
    InUse(InputUsage),
    /// A removal of this input is already unresolved.
    RemovalPending,
    /// Capture still is only available for a frozen input.
    NotFrozen,
    /// The input name is blank.
    NameEmpty,
    /// The input name exceeds the byte limit.
    NameTooLong,
    /// Another input already uses the name.
    NameTaken,
    /// Rename submitted the current name unchanged.
    NameUnchanged,
    /// The assigned category id is not in the project's category list.
    UnknownCategory(u32),
    /// A category dropped from the list is still assigned to an input.
    CategoryInUse,
    /// The project already has the maximum number of categories.
    CategoryLimit,
    /// A category name is blank.
    CategoryNameEmpty,
    /// A category name exceeds the byte limit.
    CategoryNameTooLong,
    /// Another category already uses the name (case-insensitively).
    CategoryNameTaken,
    /// The submitted category list equals the current list.
    CategoriesUnchanged,
    /// A category list has a zero or repeated id, or a control character.
    InvalidCategories,
    /// A batch import carries no items.
    NoPaths,
    /// A batch import carries too many items.
    TooManyItems,
    /// A batch import would exceed the show's input limit.
    ImportOverLimit,
    /// An import path exceeds the source locator bound.
    PathTooLong,
    /// No fresh input identifier is available.
    NoFreeId,
    /// The source configuration fails its wire bounds.
    InvalidSource,
    /// The video delay is outside `0..=600` frames.
    InvalidVideoDelay,
    /// An alias effect list exceeds its bound or carries an invalid effect.
    InvalidEffects,
    /// The current state or a value disallows the intent.
    StateDisallows,
}

impl InputRefusal {
    /// The typed message key for this refusal.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::Session(refusal) => refusal.message(),
            Self::ProjectLocked => Msg::ReasonProjectLocked,
            Self::InputLocked => Msg::ReasonInputLocked,
            Self::NeighbourLocked => Msg::ReasonNeighbourLocked,
            Self::InputFirst => Msg::ReasonInputFirst,
            Self::InputLast => Msg::ReasonInputLast,
            Self::InputLimit => Msg::ReasonInputLimit,
            Self::UnknownInput(_) => Msg::ReasonUnknownInput,
            Self::DuplicateInput(_)
            | Self::NotFrozen
            | Self::UnknownCategory(_)
            | Self::InvalidCategories
            | Self::InvalidSource
            | Self::InvalidVideoDelay
            | Self::InvalidEffects
            | Self::StateDisallows => Msg::ReasonStateDisallows,
            Self::InUse(usage) => usage.message(),
            Self::RemovalPending => Msg::ReasonRemovalPending,
            Self::NameEmpty | Self::CategoryNameEmpty => Msg::ReasonNameEmpty,
            Self::NameTooLong => Msg::ReasonNameTooLongBytes,
            Self::NameTaken => Msg::ReasonNameTaken,
            Self::NameUnchanged => Msg::ReasonNameUnchanged,
            Self::CategoryInUse => Msg::LcReasonCategoryInUse,
            Self::CategoryLimit => Msg::LcReasonCategoryLimit,
            Self::CategoryNameTooLong => Msg::LcReasonCategoryNameTooLong,
            Self::CategoryNameTaken => Msg::LcReasonCategoryTaken,
            Self::CategoriesUnchanged => Msg::LcReasonCategoriesUnchanged,
            Self::NoPaths => Msg::LcReasonNoPaths,
            Self::TooManyItems => Msg::LcReasonTooManyItems,
            Self::ImportOverLimit => Msg::LcReasonImportOverLimit,
            Self::PathTooLong => Msg::LcReasonPathTooLong,
            Self::NoFreeId => Msg::ReasonNoFreeId,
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

impl From<Refusal> for InputRefusal {
    fn from(refusal: Refusal) -> Self {
        Self::Session(refusal)
    }
}

/// One toolkit-free input workflow intent or request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InputIntent {
    /// Moves one input one position in the bank order.
    Move {
        input: InputId,
        direction: InputMoveDirection,
    },
    /// Renames one input using the exact submitted text.
    Rename { input: InputId, name: String },
    /// Freezes or resumes one input's picture.
    Freeze { input: InputId, frozen: bool },
    /// Exports one frozen input's latched picture as a PNG (request, not a
    /// command).
    CaptureStill { input: InputId },
    /// Sets one input's video delay in frames.
    VideoDelay { input: InputId, frames: u32 },
    /// Reads one alias input's current effect list (request, not a command).
    RequestAliasEffects { input: InputId },
    /// Replaces one alias input's ordered effects.
    SetAliasEffects {
        input: InputId,
        effects: Vec<WireLayerEffect>,
    },
    /// Appends one live input with a fresh identifier.
    Add {
        input: InputId,
        name: String,
        source: LiveInputSource,
    },
    /// Removes one unreferenced input through the catalogue command.
    Remove { input: InputId },
    /// Sends one Protocol 2.38 input lifecycle operation.
    Lifecycle(InputLifecycleOperation),
    /// Asks the server's desktop to pick one screen capture input's target
    /// again (request, not a command).
    PickScreenCapture { input: InputId },
    /// Steps a paged input to another page or slide.
    PageNavigate {
        input: InputId,
        navigation: PagedNavigation,
    },
    /// Creates, edits or steps one media list input.
    MediaList {
        input: InputId,
        operation: MediaListOperation,
    },
    /// Asks the server for its capture devices (request).
    RequestCaptureDevices,
    /// Asks the server for its system audio devices (request).
    RequestSystemAudioDevices,
    /// Asks the server for its screens and windows (request).
    RequestScreenCaptureTargets,
    /// Subscribes or unsubscribes the live input thumbnail feed (request).
    InputThumbnails { enabled: bool },
}

impl From<InputLifecycleOperation> for InputIntent {
    fn from(operation: InputLifecycleOperation) -> Self {
        Self::Lifecycle(operation)
    }
}

impl InputIntent {
    /// The session permission this intent needs, if any.
    ///
    /// `None` means the intent needs only a ready, synchronized connection
    /// (the thumbnail subscription).
    #[must_use]
    pub fn permission(&self) -> Option<ControlPermission> {
        match self {
            Self::Freeze { .. } | Self::PageNavigate { .. } => Some(ControlPermission::Transition),
            Self::CaptureStill { .. } | Self::RequestAliasEffects { .. } => {
                Some(ControlPermission::SelectPreview)
            }
            Self::MediaList { operation, .. } => Some(
                if matches!(
                    operation,
                    MediaListOperation::Navigate(_) | MediaListOperation::Advance { .. }
                ) {
                    ControlPermission::Transition
                } else {
                    ControlPermission::EditProject
                },
            ),
            Self::InputThumbnails { .. } => None,
            Self::Move { .. }
            | Self::Rename { .. }
            | Self::VideoDelay { .. }
            | Self::SetAliasEffects { .. }
            | Self::Add { .. }
            | Self::Remove { .. }
            | Self::Lifecycle(_)
            | Self::PickScreenCapture { .. }
            | Self::RequestCaptureDevices
            | Self::RequestSystemAudioDevices
            | Self::RequestScreenCaptureTargets => Some(ControlPermission::EditProject),
        }
    }

    /// Whether this intent maps to a protocol command.
    #[must_use]
    pub const fn is_command(&self) -> bool {
        matches!(
            self,
            Self::Move { .. }
                | Self::Rename { .. }
                | Self::Freeze { .. }
                | Self::VideoDelay { .. }
                | Self::SetAliasEffects { .. }
                | Self::Add { .. }
                | Self::Remove { .. }
                | Self::Lifecycle(_)
                | Self::PageNavigate { .. }
                | Self::MediaList { .. }
        )
    }

    /// Whether adjacent copies of this intent are replaceable values.
    #[must_use]
    pub const fn is_replaceable(&self) -> bool {
        matches!(
            self,
            Self::VideoDelay { .. }
                | Self::InputThumbnails { .. }
                | Self::RequestCaptureDevices
                | Self::RequestSystemAudioDevices
                | Self::RequestScreenCaptureTargets
        )
    }

    /// Whether this intent is an ordered command that must never be coalesced
    /// away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(&self) -> bool {
        self.is_command() && !self.is_replaceable()
    }

    /// Maps this intent to its exact protocol command payload, or `None` for
    /// a non-command request.
    ///
    /// The view supplies order and identifier checks for catalogue operations
    /// and optional stale-input checks for requests. Permission, padlock and
    /// values validation live in [`InputGate::resolve`]; callers should
    /// resolve first.
    ///
    /// # Errors
    ///
    /// Returns the stale-input, duplicate-input or edge refusal that blocks
    /// payload construction.
    #[allow(clippy::too_many_lines)] // one arm per input intent
    pub fn command_payload(
        self,
        view: Option<&ClientView>,
    ) -> Result<Option<CommandPayload>, InputRefusal> {
        match self {
            Self::Move { input, direction } => {
                Ok(Some(input_move_payload(view, input, direction)?))
            }
            Self::Rename { input, name } => {
                let view = view.ok_or(InputRefusal::Session(Refusal::NotSynchronized))?;
                require_known(view, input)?;
                Ok(Some(CommandPayload::RenameInput {
                    input: WireInputId::from_domain(input),
                    name,
                }))
            }
            Self::Freeze { input, frozen } => Ok(Some(CommandPayload::SetInputFreeze {
                input: WireInputId::from_domain(input),
                frozen,
            })),
            Self::CaptureStill { input }
            | Self::RequestAliasEffects { input }
            | Self::PickScreenCapture { input } => {
                if let Some(view) = view {
                    require_known(view, input)?;
                }
                Ok(None)
            }
            Self::VideoDelay { input, frames } => Ok(Some(CommandPayload::SetInputVideoDelay {
                input: WireInputId::from_domain(input),
                frames,
            })),
            Self::SetAliasEffects { input, effects } => Ok(Some(CommandPayload::SetAliasEffects {
                input: WireInputId::from_domain(input),
                effects,
            })),
            Self::Add {
                input,
                name,
                source,
            } => {
                let view = view.ok_or(InputRefusal::Session(Refusal::NotSynchronized))?;
                if view.inputs.contains(&input) {
                    return Err(InputRefusal::DuplicateInput(input));
                }
                Ok(Some(CommandPayload::AddInput {
                    input: WireInputId::from_domain(input),
                    name,
                    source,
                }))
            }
            Self::Remove { input } => {
                let view = view.ok_or(InputRefusal::Session(Refusal::NotSynchronized))?;
                require_known(view, input)?;
                Ok(Some(CommandPayload::RemoveInput {
                    input: WireInputId::from_domain(input),
                }))
            }
            Self::Lifecycle(operation) => {
                let view = view.ok_or(InputRefusal::Session(Refusal::NotSynchronized))?;
                check_input_lifecycle(view, &operation)?;
                Ok(Some(CommandPayload::InputLifecycle(operation)))
            }
            Self::PageNavigate { input, navigation } => {
                if let Some(view) = view {
                    require_known(view, input)?;
                }
                Ok(Some(CommandPayload::PageNavigate {
                    input: WireInputId::from_domain(input),
                    navigation,
                }))
            }
            Self::MediaList { input, operation } => {
                if let Some(view) = view {
                    let creates = matches!(operation, MediaListOperation::Create { .. });
                    if view.inputs.contains(&input) == creates {
                        return Err(if creates {
                            InputRefusal::DuplicateInput(input)
                        } else {
                            InputRefusal::UnknownInput(input)
                        });
                    }
                }
                Ok(Some(CommandPayload::MediaList {
                    input: WireInputId::from_domain(input),
                    operation,
                }))
            }
            Self::RequestCaptureDevices
            | Self::RequestSystemAudioDevices
            | Self::RequestScreenCaptureTargets
            | Self::InputThumbnails { .. } => Ok(None),
        }
    }
}

/// Pending additions, removals and known aliases not carried by [`ClientView`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InputWorkflowState {
    /// Inputs the client has added, duplicated or imported and not yet seen
    /// replicated, with their chosen names where known.
    pub pending_adds: Vec<(InputId, String)>,
    /// Inputs whose removal command is unresolved.
    pub pending_removals: Vec<InputId>,
    /// The ids of alias inputs when the caller tracks source kinds; `None`
    /// leaves alias membership unchecked.
    pub alias_inputs: Option<Vec<InputId>>,
}

impl InputWorkflowState {
    /// An empty pending-input state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending_adds: Vec::new(),
            pending_removals: Vec::new(),
            alias_inputs: None,
        }
    }

    /// Records the known alias input ids.
    #[must_use]
    pub fn with_alias_inputs(mut self, inputs: Vec<InputId>) -> Self {
        self.alias_inputs = Some(inputs);
        self
    }

    /// Whether a removal of `input` is still unresolved.
    #[must_use]
    pub fn is_removal_pending(&self, input: InputId) -> bool {
        self.pending_removals.contains(&input)
    }

    /// Number of adds still in flight.
    #[must_use]
    pub fn adds_in_flight(&self) -> usize {
        self.pending_adds.len()
    }

    /// Input identifiers currently in use by the view and pending adds.
    #[must_use]
    pub fn taken_ids(&self, view: &ClientView) -> Vec<InputId> {
        let mut ids = view.inputs.clone();
        ids.extend(self.pending_adds.iter().map(|(input, _)| *input));
        ids
    }

    /// Names currently in use by the view and pending adds.
    #[must_use]
    pub fn taken_names<'a>(&'a self, view: &'a ClientView) -> Vec<&'a str> {
        let mut names: Vec<&str> = view.input_names.iter().map(String::as_str).collect();
        names.extend(self.pending_adds.iter().map(|(_, name)| name.as_str()));
        names
    }
}

/// Session gates for input workflow controls.
///
/// This adapter keeps the shared [`ControlGate`] session fields. Input edits
/// and freeze are accepted while a transition is in flight, so those gates
/// never block them; only removal and closing check
/// [`Self::transition_in_flight`] explicitly, as the authority does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent session and gate flags
pub struct InputGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub permissions: SessionPermissions,
    pub manual_transition_in_flight: bool,
    pub transition_in_flight: bool,
}

impl InputGate {
    /// Builds a ready-session gate with no transition in flight.
    #[must_use]
    pub const fn new(
        connection_status: StudioConnectionStatus,
        has_view: bool,
        permissions: SessionPermissions,
    ) -> Self {
        Self {
            connection_status,
            has_view,
            permissions,
            manual_transition_in_flight: false,
            transition_in_flight: false,
        }
    }

    /// Builds the input gate from the shared switching control gate.
    #[must_use]
    pub const fn from_control(gate: ControlGate) -> Self {
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            permissions: gate.permissions,
            manual_transition_in_flight: gate.manual_transition_in_flight,
            transition_in_flight: gate.transition_in_flight,
        }
    }

    /// The shared switching gate this adapter represents.
    #[must_use]
    pub const fn control_gate(self) -> ControlGate {
        ControlGate {
            connection: self.connection_status,
            has_view: self.has_view,
            permissions: self.permissions,
            manual_transition_in_flight: self.manual_transition_in_flight,
            transition_in_flight: self.transition_in_flight,
        }
    }

    /// Sets whether a timed transition is in flight.
    #[must_use]
    pub const fn with_transition_in_flight(mut self, in_flight: bool) -> Self {
        self.transition_in_flight = in_flight;
        self
    }

    /// The first connection or synchronization gate that blocks any intent.
    #[must_use]
    pub const fn session_refusal(self) -> Option<Refusal> {
        match self.connection_status {
            StudioConnectionStatus::Ready => {}
            StudioConnectionStatus::ProtocolMismatch => return Some(Refusal::ProtocolMismatch),
            StudioConnectionStatus::Failed => return Some(Refusal::ConnectionFailed),
            StudioConnectionStatus::Disconnected => return Some(Refusal::NoConnection),
            StudioConnectionStatus::Launching
            | StudioConnectionStatus::Connecting
            | StudioConnectionStatus::Synchronizing
            | StudioConnectionStatus::Backoff => return Some(Refusal::NotReady),
        }
        if self.has_view {
            None
        } else {
            Some(Refusal::NotSynchronized)
        }
    }

    /// The first gate that blocks a control needing `permission`, in the
    /// order an operator would fix them: connection, synchronized state, then
    /// the session grant.
    #[must_use]
    pub const fn permission_refusal(self, permission: ControlPermission) -> Option<Refusal> {
        if let Some(refusal) = self.session_refusal() {
            return Some(refusal);
        }
        if self.permissions.allows(permission) {
            None
        } else {
            Some(Refusal::PermissionDenied(permission))
        }
    }

    /// The first session gate that blocks `intent`.
    #[must_use]
    pub fn intent_refusal(self, intent: &InputIntent) -> Option<Refusal> {
        match intent.permission() {
            Some(permission) => self.permission_refusal(permission),
            None => self.session_refusal(),
        }
    }

    /// Resolves one input intent against the session gates, the replicated
    /// view, pending-input state and input locks.
    ///
    /// # Errors
    ///
    /// Returns the first session, padlock, stale-input, usage, value or
    /// batch refusal that blocks the intent.
    pub fn resolve(
        self,
        view: Option<&ClientView>,
        state: &InputWorkflowState,
        intent: InputIntent,
    ) -> Result<InputIntent, InputRefusal> {
        if let Some(refusal) = self.intent_refusal(&intent) {
            return Err(InputRefusal::Session(refusal));
        }
        let view = view.ok_or(InputRefusal::Session(Refusal::NotSynchronized))?;
        validate_intent(view, state, self.transition_in_flight, &intent)?;
        Ok(intent)
    }
}

/// Coalesces an adjacent input workflow intent when it is a replaceable value.
///
/// Only adjacent replaceable intents merge:
///
/// * two video-delay updates of the same input keep the latest value;
/// * two thumbnail subscription toggles keep the latest on/off state;
/// * repeated identical device or screen-capture inventory requests merge
///   because one answer serves every later request.
///
/// Rename, move, freeze, still capture, alias effects, catalogue/lifecycle
/// edits, page navigation, media-list operations and requests naming a
/// specific input stay ordered and are never merged.
#[must_use]
pub fn coalesce_adjacent(tail: &mut InputIntent, incoming: &InputIntent) -> bool {
    match (tail, incoming) {
        (
            InputIntent::VideoDelay {
                input: current_input,
                frames: current_frames,
            },
            InputIntent::VideoDelay { input, frames },
        ) if *current_input == *input => {
            *current_frames = *frames;
            true
        }
        (
            InputIntent::InputThumbnails { enabled: current },
            InputIntent::InputThumbnails { enabled },
        ) => {
            *current = *enabled;
            true
        }
        (InputIntent::RequestCaptureDevices, InputIntent::RequestCaptureDevices)
        | (InputIntent::RequestSystemAudioDevices, InputIntent::RequestSystemAudioDevices)
        | (InputIntent::RequestScreenCaptureTargets, InputIntent::RequestScreenCaptureTargets) => {
            true
        }
        _ => false,
    }
}

/// The exact `ReorderInputs` payload for moving one input one step, or the
/// refusal that prevents it.
///
/// # Errors
///
/// Returns [`Refusal::NotSynchronized`] without a view, and the stale-input
/// or edge refusal for an unavailable move.
pub fn input_move_payload(
    view: Option<&ClientView>,
    input: InputId,
    direction: InputMoveDirection,
) -> Result<CommandPayload, InputRefusal> {
    let view = view.ok_or(InputRefusal::Session(Refusal::NotSynchronized))?;
    let index = require_known(view, input)?;
    let neighbor = match direction {
        InputMoveDirection::Up => index.checked_sub(1).ok_or(InputRefusal::InputFirst)?,
        InputMoveDirection::Down => (index + 1 < view.inputs.len())
            .then_some(index + 1)
            .ok_or(InputRefusal::InputLast)?,
    };
    let mut inputs = view.inputs.clone();
    inputs.swap(index, neighbor);
    Ok(CommandPayload::ReorderInputs {
        inputs: inputs.into_iter().map(WireInputId::from_domain).collect(),
    })
}

/// Refuses an input lifecycle operation whose existing or fresh inputs the
/// latest view contradicts.
///
/// # Errors
///
/// Returns [`InputRefusal::UnknownInput`] when an edited input is gone, or
/// [`InputRefusal::DuplicateInput`] when an added identifier is already used.
pub fn check_input_lifecycle(
    view: &ClientView,
    operation: &InputLifecycleOperation,
) -> Result<(), InputRefusal> {
    use InputLifecycleOperation as Op;
    match operation {
        Op::Duplicate { source, input, .. } => {
            let source = source.to_domain();
            if !view.inputs.contains(&source) {
                return Err(InputRefusal::UnknownInput(source));
            }
            let input = input.to_domain();
            if view.inputs.contains(&input) {
                return Err(InputRefusal::DuplicateInput(input));
            }
        }
        Op::ReplaceSource { input, .. }
        | Op::SetCategory { input, .. }
        | Op::SetColor { input, .. }
        | Op::SetPaused { input, .. }
        | Op::SetClosed { input, .. } => {
            let input = input.to_domain();
            if !view.inputs.contains(&input) {
                return Err(InputRefusal::UnknownInput(input));
            }
        }
        Op::Import { items } => {
            if let Some(item) = items
                .iter()
                .find(|item| view.inputs.contains(&item.input.to_domain()))
            {
                return Err(InputRefusal::DuplicateInput(item.input.to_domain()));
            }
        }
        Op::RemoveInputs { inputs } => {
            for input in inputs {
                let input = input.to_domain();
                if !view.inputs.contains(&input) {
                    return Err(InputRefusal::UnknownInput(input));
                }
            }
        }
        Op::SetCategories { .. } => {}
    }
    Ok(())
}

/// The single reference that keeps `input` from removal, mirroring the
/// server's desired and realized switcher rule.
///
/// This covers Program, Preview, manual-transition endpoints, configured
/// Stinger media, and overlays on air or queued.
#[must_use]
pub fn input_usage(view: &ClientView, input: InputId) -> Option<InputUsage> {
    let switcher = view.switcher;
    let in_manual = |status: ManualTransitionStatus| match status {
        ManualTransitionStatus::Active(transition) => {
            transition.from == input || transition.to == input
        }
        ManualTransitionStatus::Inactive => false,
    };
    let overlays = || view.desired_overlays.iter().chain(&view.realized_overlays);
    if switcher.desired.program == input || switcher.realized.program == input {
        Some(InputUsage::OnProgram)
    } else if switcher.desired.preview == input || switcher.realized.preview == input {
        Some(InputUsage::OnPreview)
    } else if in_manual(switcher.desired_manual_transition)
        || in_manual(switcher.realized_manual_transition)
    {
        Some(InputUsage::InTransition)
    } else if view
        .stingers
        .iter()
        .any(|stinger| stinger.media_input == input)
    {
        Some(InputUsage::StingerMedia)
    } else if overlays()
        .any(|overlay| overlay.source == Some(input) && (overlay.active || overlay.opacity > 0))
    {
        Some(InputUsage::OverlayOnAir)
    } else if overlays().any(|overlay| overlay.queued_sources.contains(&input)) {
        Some(InputUsage::OverlayQueued)
    } else {
        None
    }
}

/// The first free input identifier: one past the largest in `taken`, or the
/// smallest free identifier when the largest is exhausted.
#[must_use]
pub fn next_free_input_id(taken: &[InputId]) -> Option<InputId> {
    let largest = taken
        .iter()
        .map(|input| input.get().get())
        .max()
        .unwrap_or(0);
    largest
        .checked_add(1)
        .and_then(NonZeroU128::new)
        .or_else(|| {
            (1..=u128::MAX)
                .filter_map(NonZeroU128::new)
                .find(|candidate| !taken.iter().any(|input| input.get() == *candidate))
        })
        .map(InputId::new)
}

/// Allocates `count` fresh input identifiers, each one past the largest in
/// `taken` or already picked.
#[must_use]
pub fn allocate_input_ids(taken: &[InputId], count: usize) -> Option<Vec<InputId>> {
    let mut taken = taken.to_vec();
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        let id = next_free_input_id(&taken)?;
        taken.push(id);
        ids.push(id);
    }
    Some(ids)
}

fn require_known(view: &ClientView, input: InputId) -> Result<usize, InputRefusal> {
    view.inputs
        .iter()
        .position(|candidate| *candidate == input)
        .ok_or(InputRefusal::UnknownInput(input))
}

fn require_project_unlocked(view: &ClientView) -> Result<(), InputRefusal> {
    if view.edit_locks.project {
        Err(InputRefusal::ProjectLocked)
    } else {
        Ok(())
    }
}

fn require_input_editable(view: &ClientView, input: InputId) -> Result<usize, InputRefusal> {
    require_project_unlocked(view)?;
    let index = require_known(view, input)?;
    if view.edit_locks.is_input_locked(input) {
        Err(InputRefusal::InputLocked)
    } else {
        Ok(index)
    }
}

fn validate_name(
    view: &ClientView,
    state: &InputWorkflowState,
    name: &str,
    ignore: Option<InputId>,
    extra_taken: &[&str],
) -> Result<(), InputRefusal> {
    if name.trim().is_empty() {
        return Err(InputRefusal::NameEmpty);
    }
    if name.len() > MAX_INPUT_NAME_BYTES {
        return Err(InputRefusal::NameTooLong);
    }
    let taken = view
        .inputs
        .iter()
        .zip(&view.input_names)
        .any(|(input, existing)| Some(*input) != ignore && existing == name)
        || state
            .pending_adds
            .iter()
            .any(|(input, existing)| Some(*input) != ignore && existing == name)
        || extra_taken.contains(&name);
    if taken {
        Err(InputRefusal::NameTaken)
    } else {
        Ok(())
    }
}

fn validate_locator(locator: &str) -> Result<(), InputRefusal> {
    if locator.trim().is_empty()
        || locator.len() > MAX_INPUT_SOURCE_BYTES
        || locator.chars().any(char::is_control)
    {
        Err(InputRefusal::InvalidSource)
    } else {
        Ok(())
    }
}

fn validate_effects(effects: &[WireLayerEffect]) -> Result<(), InputRefusal> {
    if effects.len() > MAX_SCENE_LAYER_EFFECTS || effects.iter().any(|effect| !effect.is_valid()) {
        Err(InputRefusal::InvalidEffects)
    } else {
        Ok(())
    }
}

fn mask_fits(mask: WireLayerMask, crop: Option<WireLayerCrop>) -> bool {
    let (width, height) = crop.map_or((MAX_SOURCE_CROP_SIDE, MAX_SOURCE_CROP_SIDE), |crop| {
        (crop.width, crop.height)
    });
    mask.width > 0
        && mask.height > 0
        && mask
            .x
            .checked_add(mask.width)
            .is_some_and(|right| right <= width)
        && mask
            .y
            .checked_add(mask.height)
            .is_some_and(|bottom| bottom <= height)
}

fn validate_network_config(config: &NetworkStreamConfig) -> Result<(), InputRefusal> {
    config
        .validate()
        .map(|_| ())
        .map_err(|_| InputRefusal::InvalidSource)
}

fn validate_capture_config(config: &CaptureInputConfig) -> Result<(), InputRefusal> {
    config.validate().map_err(|_| InputRefusal::InvalidSource)
}

fn validate_system_audio_config(config: &SystemAudioConfig) -> Result<(), InputRefusal> {
    config.validate().map_err(|_| InputRefusal::InvalidSource)
}

fn validate_image_request(config: &ImageInputConfig) -> Result<(), InputRefusal> {
    config
        .validate_request()
        .map_err(|_| InputRefusal::InvalidSource)
}

fn validate_image_config(config: &ImageInputConfig) -> Result<(), InputRefusal> {
    config.validate().map_err(|_| InputRefusal::InvalidSource)
}

fn validate_slideshow_request(config: &SlideshowConfig) -> Result<(), InputRefusal> {
    config
        .validate_request()
        .map_err(|_| InputRefusal::InvalidSource)
}

fn validate_slideshow_config(config: &SlideshowConfig) -> Result<(), InputRefusal> {
    config.validate().map_err(|_| InputRefusal::InvalidSource)
}

fn validate_screen_capture_config(config: &ScreenCaptureConfig) -> Result<(), InputRefusal> {
    config.validate().map_err(|_| InputRefusal::InvalidSource)
}

fn validate_live_input_source(
    view: &ClientView,
    source: &LiveInputSource,
) -> Result<(), InputRefusal> {
    match source {
        LiveInputSource::Solid { .. }
        | LiveInputSource::Bars
        | LiveInputSource::Replay
        | LiveInputSource::ProgramFeed
        | LiveInputSource::PreviewFeed => Ok(()),
        LiveInputSource::NetworkStream(config) => validate_network_config(config),
        LiveInputSource::Capture(config) => validate_capture_config(config),
        LiveInputSource::SystemAudio(config) => validate_system_audio_config(config),
        LiveInputSource::Image(config) => validate_image_request(config),
        LiveInputSource::Slideshow(config) => validate_slideshow_request(config),
        LiveInputSource::ScreenCapture(config) => validate_screen_capture_config(config),
        LiveInputSource::Alias {
            target,
            crop,
            effects,
            opacity: _,
            mask,
        } => {
            let target = target.to_domain();
            if !view.inputs.contains(&target) {
                return Err(InputRefusal::UnknownInput(target));
            }
            if crop.is_some_and(|crop| !crop.fits_source()) {
                return Err(InputRefusal::InvalidSource);
            }
            validate_effects(effects)?;
            if mask.is_some_and(|mask| !mask_fits(mask, *crop)) {
                return Err(InputRefusal::InvalidSource);
            }
            Ok(())
        }
    }
}

fn validate_wire_input_source(source: &WireInputSource) -> Result<(), InputRefusal> {
    match source {
        WireInputSource::Generator { .. } | WireInputSource::Replay => Ok(()),
        WireInputSource::Media { uri } => validate_locator(uri),
        WireInputSource::Device { stable_key } => {
            validate_locator(stable_key)?;
            fm_protocol::validate_stable_key(stable_key).map_err(|_| InputRefusal::InvalidSource)
        }
        WireInputSource::Network { endpoint } => {
            validate_locator(endpoint)?;
            let config = NetworkStreamConfig::new(endpoint.clone());
            validate_network_config(&config)
        }
        WireInputSource::SystemAudio(config) => validate_system_audio_config(config),
        WireInputSource::Image(config) => validate_image_config(config),
        WireInputSource::Slideshow(config) => validate_slideshow_config(config),
        WireInputSource::ScreenCapture(config) => validate_screen_capture_config(config),
    }
}

fn validate_categories(
    view: &ClientView,
    categories: &[InputCategoryStatus],
) -> Result<(), InputRefusal> {
    if categories.len() > MAX_INPUT_CATEGORIES {
        return Err(InputRefusal::CategoryLimit);
    }
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for category in categories {
        if category.id == 0 || !ids.insert(category.id) {
            return Err(InputRefusal::InvalidCategories);
        }
        if category.name.trim().is_empty() {
            return Err(InputRefusal::CategoryNameEmpty);
        }
        if category.name.len() > MAX_INPUT_CATEGORY_NAME_BYTES {
            return Err(InputRefusal::CategoryNameTooLong);
        }
        if category.name.chars().any(char::is_control) {
            return Err(InputRefusal::InvalidCategories);
        }
        if !names.insert(category.name.to_lowercase()) {
            return Err(InputRefusal::CategoryNameTaken);
        }
    }
    if view
        .input_lifecycle
        .iter()
        .any(|lifecycle| lifecycle.category.is_some_and(|id| !ids.contains(&id)))
    {
        return Err(InputRefusal::CategoryInUse);
    }
    if categories == view.input_categories.as_slice() {
        return Err(InputRefusal::CategoriesUnchanged);
    }
    Ok(())
}

/// Splits a pasted path list: one path per line, trimmed, surrounding
/// quotes (as file managers copy them) removed, blank lines and repeats
/// skipped.
#[must_use]
pub fn parse_import_paths(text: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for line in text.lines() {
        let mut path = line.trim();
        for quote in ['"', '\''] {
            if path.len() >= 2 && path.starts_with(quote) && path.ends_with(quote) {
                path = path[1..path.len() - 1].trim();
            }
        }
        if !path.is_empty() && !paths.iter().any(|seen| seen == path) {
            paths.push(path.to_owned());
        }
    }
    paths
}

/// Why a batch import of `paths` into a show of `inputs` inputs (counting
/// adds in flight) would be refused before sending, if it would be.
#[must_use]
pub fn import_problem(paths: &[String], inputs: usize) -> Option<&'static str> {
    if paths.is_empty() {
        Some(InputRefusal::NoPaths.english())
    } else if paths.len() > MAX_BATCH_IMPORT_ITEMS {
        Some(InputRefusal::TooManyItems.english())
    } else if inputs + paths.len() > MAX_LIVE_INPUTS {
        Some(InputRefusal::ImportOverLimit.english())
    } else if paths.iter().any(|path| path.len() > MAX_INPUT_SOURCE_BYTES) {
        Some(InputRefusal::PathTooLong.english())
    } else {
        None
    }
}

fn validate_import(
    view: &ClientView,
    state: &InputWorkflowState,
    items: &[ImportItemSpec],
) -> Result<(), InputRefusal> {
    if items.is_empty() {
        return Err(InputRefusal::NoPaths);
    }
    if items.len() > MAX_BATCH_IMPORT_ITEMS {
        return Err(InputRefusal::TooManyItems);
    }
    if view.inputs.len() + state.pending_adds.len() + items.len() > MAX_LIVE_INPUTS {
        return Err(InputRefusal::ImportOverLimit);
    }
    let mut ids = BTreeSet::new();
    let mut names: Vec<&str> = Vec::new();
    for item in items {
        if item.uri.trim().is_empty() {
            return Err(InputRefusal::InvalidSource);
        }
        if item.uri.len() > MAX_INPUT_SOURCE_BYTES {
            return Err(InputRefusal::PathTooLong);
        }
        let input = item.input.to_domain();
        if view.inputs.contains(&input)
            || state.pending_adds.iter().any(|(id, _)| *id == input)
            || !ids.insert(input)
        {
            return Err(InputRefusal::DuplicateInput(input));
        }
        if let Some(name) = &item.name {
            validate_name(view, state, name, None, &names)?;
            names.push(name.as_str());
        }
    }
    Ok(())
}

fn closing_usage(view: &ClientView, input: InputId) -> Option<InputUsage> {
    let switcher = view.switcher;
    let in_manual = |status: ManualTransitionStatus| match status {
        ManualTransitionStatus::Active(transition) => {
            transition.from == input || transition.to == input
        }
        ManualTransitionStatus::Inactive => false,
    };
    if switcher.desired.program == input || switcher.realized.program == input {
        Some(InputUsage::OnProgram)
    } else if in_manual(switcher.desired_manual_transition)
        || in_manual(switcher.realized_manual_transition)
    {
        Some(InputUsage::InTransition)
    } else if view
        .desired_overlays
        .iter()
        .chain(&view.realized_overlays)
        .any(|overlay| overlay.source == Some(input) && (overlay.active || overlay.opacity > 0))
    {
        Some(InputUsage::OverlayOnAir)
    } else {
        None
    }
}

#[allow(clippy::too_many_lines)] // one validation path per lifecycle operation
fn validate_lifecycle(
    view: &ClientView,
    state: &InputWorkflowState,
    transition_in_flight: bool,
    operation: &InputLifecycleOperation,
) -> Result<(), InputRefusal> {
    use InputLifecycleOperation as Op;
    require_project_unlocked(view)?;
    match operation {
        Op::Duplicate {
            source,
            input,
            name,
        } => {
            let source = source.to_domain();
            if !view.inputs.contains(&source) {
                return Err(InputRefusal::UnknownInput(source));
            }
            if view.inputs.len() + state.pending_adds.len() >= MAX_LIVE_INPUTS {
                return Err(InputRefusal::InputLimit);
            }
            let input = input.to_domain();
            if view.inputs.contains(&input) || state.pending_adds.iter().any(|(id, _)| *id == input)
            {
                return Err(InputRefusal::DuplicateInput(input));
            }
            if let Some(name) = name {
                validate_name(view, state, name, None, &[])?;
            }
            Ok(())
        }
        Op::ReplaceSource { input, source } => {
            require_input_editable(view, input.to_domain())?;
            validate_wire_input_source(source)
        }
        Op::SetCategory { input, category } => {
            require_input_editable(view, input.to_domain())?;
            if let Some(category) = category
                && !view
                    .input_categories
                    .iter()
                    .any(|candidate| candidate.id == *category)
            {
                return Err(InputRefusal::UnknownCategory(*category));
            }
            Ok(())
        }
        Op::SetColor { input, .. } | Op::SetPaused { input, .. } => {
            require_input_editable(view, input.to_domain()).map(|_| ())
        }
        Op::SetClosed { input, closed } => {
            let input = input.to_domain();
            require_input_editable(view, input)?;
            if *closed && !view.lifecycle(input).closed {
                if let Some(usage) = closing_usage(view, input) {
                    return Err(InputRefusal::InUse(usage));
                }
                if transition_in_flight {
                    return Err(InputRefusal::Session(Refusal::TransitionInFlight));
                }
            }
            Ok(())
        }
        Op::SetCategories { categories } => validate_categories(view, categories),
        Op::Import { items } => validate_import(view, state, items),
        Op::RemoveInputs { inputs } => {
            if inputs.is_empty() || inputs.len() > MAX_LIVE_INPUTS {
                return Err(InputRefusal::StateDisallows);
            }
            let mut seen = BTreeSet::new();
            for input in inputs {
                let input = input.to_domain();
                if !seen.insert(input) {
                    return Err(InputRefusal::StateDisallows);
                }
                require_input_editable(view, input)?;
                if state.is_removal_pending(input) {
                    return Err(InputRefusal::RemovalPending);
                }
                if let Some(usage) = input_usage(view, input) {
                    return Err(InputRefusal::InUse(usage));
                }
            }
            if transition_in_flight {
                return Err(InputRefusal::Session(Refusal::TransitionInFlight));
            }
            Ok(())
        }
    }
}

fn validate_media_list(
    view: &ClientView,
    state: &InputWorkflowState,
    input: InputId,
    operation: &MediaListOperation,
) -> Result<(), InputRefusal> {
    match operation {
        MediaListOperation::Create { name, .. } => {
            require_project_unlocked(view)?;
            if view.inputs.len() + state.pending_adds.len() >= MAX_LIVE_INPUTS {
                return Err(InputRefusal::InputLimit);
            }
            if view.inputs.contains(&input) || state.pending_adds.iter().any(|(id, _)| *id == input)
            {
                return Err(InputRefusal::DuplicateInput(input));
            }
            validate_name(view, state, name, None, &[])
        }
        MediaListOperation::Set { .. } => require_input_editable(view, input).map(|_| ()),
        MediaListOperation::Navigate(_) | MediaListOperation::Advance { .. } => {
            require_known(view, input).map(|_| ())
        }
    }
}

fn validate_alias_known(state: &InputWorkflowState, input: InputId) -> Result<(), InputRefusal> {
    if state
        .alias_inputs
        .as_ref()
        .is_some_and(|aliases| !aliases.contains(&input))
    {
        Err(InputRefusal::StateDisallows)
    } else {
        Ok(())
    }
}

#[allow(clippy::too_many_lines)] // one validation path per input intent
fn validate_intent(
    view: &ClientView,
    state: &InputWorkflowState,
    transition_in_flight: bool,
    intent: &InputIntent,
) -> Result<(), InputRefusal> {
    match intent {
        InputIntent::Move { input, direction } => {
            let index = require_input_editable(view, *input)?;
            let neighbor = match direction {
                InputMoveDirection::Up => index.checked_sub(1).ok_or(InputRefusal::InputFirst)?,
                InputMoveDirection::Down => (index + 1 < view.inputs.len())
                    .then_some(index + 1)
                    .ok_or(InputRefusal::InputLast)?,
            };
            if view.edit_locks.is_input_locked(view.inputs[neighbor]) {
                return Err(InputRefusal::NeighbourLocked);
            }
            Ok(())
        }
        InputIntent::Rename { input, name } => {
            let index = require_input_editable(view, *input)?;
            if view.input_names[index] == *name {
                return Err(InputRefusal::NameUnchanged);
            }
            validate_name(view, state, name, Some(*input), &[])
        }
        InputIntent::Freeze { input, .. } => require_known(view, *input).map(|_| ()),
        InputIntent::CaptureStill { input } => {
            require_known(view, *input)?;
            if view
                .frozen_inputs
                .iter()
                .any(|frozen| frozen.to_domain() == *input)
            {
                Ok(())
            } else {
                Err(InputRefusal::NotFrozen)
            }
        }
        InputIntent::VideoDelay { input, frames } => {
            require_input_editable(view, *input)?;
            if *frames > MAX_WIRE_INPUT_VIDEO_DELAY_FRAMES {
                return Err(InputRefusal::InvalidVideoDelay);
            }
            Ok(())
        }
        InputIntent::RequestAliasEffects { input } => {
            require_known(view, *input)?;
            validate_alias_known(state, *input)
        }
        InputIntent::SetAliasEffects { input, effects } => {
            require_input_editable(view, *input)?;
            validate_alias_known(state, *input)?;
            validate_effects(effects)
        }
        InputIntent::Add {
            input,
            name,
            source,
        } => {
            require_project_unlocked(view)?;
            if view.inputs.len() + state.pending_adds.len() >= MAX_LIVE_INPUTS {
                return Err(InputRefusal::InputLimit);
            }
            if view.inputs.contains(input) || state.pending_adds.iter().any(|(id, _)| id == input) {
                return Err(InputRefusal::DuplicateInput(*input));
            }
            validate_name(view, state, name, None, &[])?;
            validate_live_input_source(view, source)
        }
        InputIntent::Remove { input } => {
            require_input_editable(view, *input)?;
            if state.is_removal_pending(*input) {
                return Err(InputRefusal::RemovalPending);
            }
            if let Some(usage) = input_usage(view, *input) {
                return Err(InputRefusal::InUse(usage));
            }
            if transition_in_flight {
                return Err(InputRefusal::Session(Refusal::TransitionInFlight));
            }
            Ok(())
        }
        InputIntent::Lifecycle(operation) => {
            validate_lifecycle(view, state, transition_in_flight, operation)
        }
        InputIntent::PickScreenCapture { input } => {
            require_input_editable(view, *input)?;
            if view.screen_capture_input(*input).is_some() {
                Ok(())
            } else {
                Err(InputRefusal::StateDisallows)
            }
        }
        InputIntent::PageNavigate { input, navigation } => {
            require_known(view, *input)?;
            if let PagedNavigation::Goto(page) = navigation
                && *page >= MAX_PAGED_PAGES
            {
                return Err(InputRefusal::StateDisallows);
            }
            Ok(())
        }
        InputIntent::MediaList { input, operation } => {
            validate_media_list(view, state, *input, operation)
        }
        InputIntent::RequestCaptureDevices
        | InputIntent::RequestSystemAudioDevices
        | InputIntent::RequestScreenCaptureTargets
        | InputIntent::InputThumbnails { .. } => Ok(()),
    }
}

/// Which inputs the bank shows. Local to this console.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BankFilter {
    #[default]
    All,
    /// Inputs without a category.
    Uncategorised,
    /// Inputs filed under one category id.
    Category(u32),
}

impl BankFilter {
    /// Whether an input with `lifecycle` passes the filter.
    #[must_use]
    pub fn shows(self, lifecycle: InputLifecycleStatus) -> bool {
        match self {
            Self::All => true,
            Self::Uncategorised => lifecycle.category.is_none(),
            Self::Category(id) => lifecycle.category == Some(id),
        }
    }

    /// The filter after the category list changed: a category that no
    /// longer exists falls back to All, and so does Uncategorised once the
    /// project has no categories (its chip is gone).
    #[must_use]
    pub fn reconciled(self, categories: &[InputCategoryStatus]) -> Self {
        match self {
            Self::Category(id) if !categories.iter().any(|category| category.id == id) => Self::All,
            Self::Uncategorised if categories.is_empty() => Self::All,
            filter => filter,
        }
    }
}

/// Bank positions (indices into [`ClientView::inputs`]) the filter shows,
/// in bank order. Tiles keep their real position, so number keys and the
/// tile key caps still name the same input whatever is hidden.
#[must_use]
pub fn visible_inputs(view: &ClientView, filter: BankFilter) -> Vec<usize> {
    (0..view.inputs.len())
        .filter(|index| {
            filter.shows(
                view.input_lifecycle
                    .get(*index)
                    .copied()
                    .unwrap_or_default(),
            )
        })
        .collect()
}

/// A status badge painted on an input tile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifecycleBadge {
    Offline(InputOfflineReason),
    Closed,
    Paused,
}

impl LifecycleBadge {
    /// The badge text in the console language.
    #[must_use]
    pub fn text(self, l: Locale) -> &'static str {
        l.text(match self {
            Self::Offline(_) => Msg::LcBadgeOffline,
            Self::Closed => Msg::LcBadgeClosed,
            Self::Paused => Msg::PlaylistStatePaused,
        })
    }

    /// The badge's tile hover wording: offline names its reason token.
    #[must_use]
    pub fn detail(self, l: Locale) -> String {
        match self {
            Self::Offline(reason) => l.format(
                Msg::LcOfflineDetail,
                &[
                    ("badge", Arg::Str(self.text(l))),
                    ("reason", Arg::Str(reason.token())),
                ],
            ),
            Self::Closed | Self::Paused => self.text(l).to_owned(),
        }
    }
}

/// The badges of one input, most severe first: an offline source, then a
/// closed input, then a paused one.
#[must_use]
pub fn lifecycle_badges(status: InputLifecycleStatus) -> Vec<LifecycleBadge> {
    let mut badges = Vec::new();
    if let Some(reason) = status.offline {
        badges.push(LifecycleBadge::Offline(reason));
    }
    if status.closed {
        badges.push(LifecycleBadge::Closed);
    }
    if status.paused {
        badges.push(LifecycleBadge::Paused);
    }
    badges
}

/// The first line of a tile's hover: its name, its category, and each
/// badge's detail, joined by ` · `.
#[must_use]
pub fn tile_status_line(
    l: Locale,
    name: &str,
    status: InputLifecycleStatus,
    categories: &[InputCategoryStatus],
) -> String {
    let mut parts = vec![name.to_owned()];
    if let Some(category) = status
        .category
        .and_then(|id| categories.iter().find(|category| category.id == id))
    {
        parts.push(category.name.clone());
    }
    parts.extend(
        lifecycle_badges(status)
            .into_iter()
            .map(|badge| badge.detail(l)),
    );
    parts.join(" · ")
}

/// The next category id: one past the largest in use (ids are nonzero and
/// client-chosen).
#[must_use]
pub fn next_category_id<'a>(ids: impl IntoIterator<Item = &'a InputCategoryStatus>) -> Option<u32> {
    ids.into_iter()
        .map(|category| category.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
}

/// Why `name` cannot name a category beside `others`, if it cannot.
/// Names are unique case-insensitively.
#[must_use]
pub fn category_name_problem<'a>(
    name: &str,
    others: impl IntoIterator<Item = &'a str>,
) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        Some(InputRefusal::CategoryNameEmpty.english())
    } else if name.len() > MAX_INPUT_CATEGORY_NAME_BYTES {
        Some(InputRefusal::CategoryNameTooLong.english())
    } else if others
        .into_iter()
        .any(|other| other.trim().to_lowercase() == name.to_lowercase())
    {
        Some(InputRefusal::CategoryNameTaken.english())
    } else {
        None
    }
}

/// Why a category list draft cannot be saved over `current`, if it cannot.
#[must_use]
pub fn categories_problem(
    draft: &[InputCategoryStatus],
    current: &[InputCategoryStatus],
) -> Option<&'static str> {
    if draft.len() > MAX_INPUT_CATEGORIES {
        return Some(InputRefusal::CategoryLimit.english());
    }
    for (index, row) in draft.iter().enumerate() {
        let others = draft
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .map(|(_, other)| other.name.as_str());
        if let Some(problem) = category_name_problem(&row.name, others) {
            return Some(problem);
        }
    }
    let trimmed: Vec<InputCategoryStatus> = trimmed_categories(draft);
    (trimmed == current).then_some(InputRefusal::CategoriesUnchanged.english())
}

/// The category list with each name trimmed, as a save sends it.
#[must_use]
pub fn trimmed_categories(draft: &[InputCategoryStatus]) -> Vec<InputCategoryStatus> {
    draft
        .iter()
        .map(|row| InputCategoryStatus {
            id: row.id,
            name: row.name.trim().to_owned(),
        })
        .collect()
}

/// Whether any input is filed under category `id`.
#[must_use]
pub fn category_in_use(view: &ClientView, id: u32) -> bool {
    view.input_lifecycle
        .iter()
        .any(|lifecycle| lifecycle.category == Some(id))
}

/// The kind of a replacement source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceKind {
    Solid,
    Bars,
    Media,
    Device,
    Network,
    /// A system audio capture device (AU-011), picked from the server's
    /// list or typed.
    SystemAudio,
    /// A screen or window of the server's desktop (IN-011), picked from
    /// the server's list.
    ScreenCapture,
}

impl SourceKind {
    pub const ALL: [Self; 7] = [
        Self::Solid,
        Self::Bars,
        Self::Media,
        Self::Device,
        Self::Network,
        Self::SystemAudio,
        Self::ScreenCapture,
    ];

    /// The kind's short label.
    #[must_use]
    pub const fn key(self) -> Msg {
        match self {
            Self::Solid => Msg::LcSourceSolid,
            Self::Bars => Msg::LcSourceBars,
            Self::Media => Msg::LcSourceMedia,
            Self::Device => Msg::LcSourceDevice,
            Self::Network => Msg::LcSourceNetwork,
            Self::SystemAudio => Msg::KindSystemAudioKey,
            Self::ScreenCapture => Msg::KindScreenCaptureKey,
        }
    }

    /// The kind's hover explanation.
    #[must_use]
    pub const fn hover(self) -> Msg {
        match self {
            Self::Solid => Msg::LcSourceSolidHover,
            Self::Bars => Msg::LcSourceBarsHover,
            Self::Media => Msg::LcSourceMediaHover,
            Self::Device => Msg::LcSourceDeviceHover,
            Self::Network => Msg::LcSourceNetworkHover,
            Self::SystemAudio => Msg::KindSystemAudioHover,
            Self::ScreenCapture => Msg::KindScreenCaptureHover,
        }
    }

    /// The hover of the kind's text field, for kinds that have one.
    #[must_use]
    pub const fn field_hover(self) -> Option<Msg> {
        match self {
            Self::Solid | Self::Bars | Self::SystemAudio | Self::ScreenCapture => None,
            Self::Media => Some(Msg::LcSourceMediaFieldHover),
            Self::Device => Some(Msg::LcSourceDeviceFieldHover),
            Self::Network => Some(Msg::LcSourceNetworkFieldHover),
        }
    }
}

/// The open Replace source dialog.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplaceDraft {
    pub input: InputId,
    pub name: String,
    pub kind: SourceKind,
    pub color: InputColour,
    /// The media path, device key, or network endpoint.
    pub text: String,
    /// The system audio device form.
    pub system_audio: SystemAudioDraft,
    /// The screen or window capture form.
    pub screen_capture: ScreenCaptureDraft,
}

impl ReplaceDraft {
    /// A fresh replacement draft for `input` starting on a solid colour.
    #[must_use]
    pub fn new(input: InputId, name: &str) -> Self {
        Self {
            input,
            name: name.to_owned(),
            kind: SourceKind::Solid,
            color: DEFAULT_SOLID_COLOUR,
            text: String::new(),
            system_audio: SystemAudioDraft::default(),
            screen_capture: ScreenCaptureDraft::default(),
        }
    }

    /// The replacement source, or why it cannot be sent.
    ///
    /// # Errors
    ///
    /// Returns the English catalog reason of the first invalid field.
    pub fn source(&self) -> Result<WireInputSource, &'static str> {
        let text = self.text.trim();
        let checked = || {
            if text.is_empty() {
                Err(Msg::LcReasonSourceEmpty.en())
            } else if text.len() > MAX_INPUT_SOURCE_BYTES {
                Err(Msg::LcReasonSourceTooLong.en())
            } else {
                Ok(text.to_owned())
            }
        };
        Ok(match self.kind {
            SourceKind::Solid => WireInputSource::Generator {
                video: WireGeneratorVideo::Solid {
                    rgba: [self.color.red, self.color.green, self.color.blue, 255],
                },
                tone_hz: None,
            },
            SourceKind::Bars => WireInputSource::Generator {
                video: WireGeneratorVideo::Bars,
                tone_hz: None,
            },
            SourceKind::Media => WireInputSource::Media { uri: checked()? },
            SourceKind::Device => WireInputSource::Device {
                stable_key: checked()?,
            },
            SourceKind::Network => WireInputSource::Network {
                endpoint: checked()?,
            },
            SourceKind::SystemAudio => WireInputSource::SystemAudio(self.system_audio.config()?),
            SourceKind::ScreenCapture => {
                WireInputSource::ScreenCapture(self.screen_capture.config()?)
            }
        })
    }
}

/// The open Categories dialog: the edited list and the new-category field.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CategoriesDraft {
    pub rows: Vec<InputCategoryStatus>,
    pub new_name: String,
}

/// The open Import files dialog.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ImportDraft {
    pub text: String,
    pub focus_pending: bool,
}

/// Console-local lifecycle state: the bank filter and the open dialogs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LifecyclePanel {
    pub filter: BankFilter,
    pub replace: Option<ReplaceDraft>,
    pub categories: Option<CategoriesDraft>,
    pub import: Option<ImportDraft>,
    /// The largest identifier this console handed to a duplicate or import,
    /// so a second request sent before the first replicates never reuses it.
    pub reserved: Option<InputId>,
}

impl LifecyclePanel {
    /// Whether a lifecycle dialog is open (and owns the keyboard).
    #[must_use]
    pub const fn dialog_open(&self) -> bool {
        self.replace.is_some() || self.categories.is_some() || self.import.is_some()
    }

    /// Drops dialogs and filters the latest replicated state invalidated.
    pub fn reconcile(&mut self, view: Option<&ClientView>) {
        let Some(view) = view else {
            self.replace = None;
            self.categories = None;
            self.import = None;
            return;
        };
        self.filter = self.filter.reconciled(&view.input_categories);
        if self
            .replace
            .as_ref()
            .is_some_and(|draft| !view.inputs.contains(&draft.input))
        {
            self.replace = None;
        }
    }

    /// Picks `count` fresh identifiers past `taken` and every identifier this
    /// console already handed out, remembering the largest so a second request
    /// sent before the first replicates never reuses it.
    #[must_use]
    pub fn allocate_ids(&mut self, taken: &[InputId], count: usize) -> Option<Vec<InputId>> {
        let mut taken = taken.to_vec();
        taken.extend(self.reserved);
        let ids = allocate_input_ids(&taken, count)?;
        if let Some(last) = ids.last() {
            self.reserved = Some(*last);
        }
        Some(ids)
    }

    /// Opens Replace source at a solid colour.
    pub fn open_replace(&mut self, input: InputId, name: &str) {
        self.replace = Some(ReplaceDraft::new(input, name));
    }

    /// Opens Replace source on a system audio input at its device.
    pub fn replace_system_audio(&mut self, input: InputId, name: &str, config: &SystemAudioConfig) {
        let mut draft = ReplaceDraft::new(input, name);
        draft.kind = SourceKind::SystemAudio;
        draft.system_audio = SystemAudioDraft::of(config);
        self.replace = Some(draft);
    }

    /// Opens Replace source on a screen or window capture input at its current
    /// target, crop, pointer, rate, slate, and audio.
    pub fn replace_screen_capture(
        &mut self,
        input: InputId,
        name: &str,
        config: &ScreenCaptureConfig,
    ) {
        let mut draft = ReplaceDraft::new(input, name);
        draft.kind = SourceKind::ScreenCapture;
        draft.screen_capture = ScreenCaptureDraft {
            config: config.clone(),
        };
        self.replace = Some(draft);
    }

    /// Opens Categories from `view`'s current category list.
    pub fn open_categories(&mut self, view: &ClientView) {
        self.categories = Some(CategoriesDraft {
            rows: view.input_categories.clone(),
            new_name: String::new(),
        });
    }

    /// Opens the Import files dialog with the path field focused.
    pub fn open_import(&mut self) {
        self.import = Some(ImportDraft {
            text: String::new(),
            focus_pending: true,
        });
    }
}

/// Width of the narrowest (compact) input tile.
pub const MIN_TILE_WIDTH: f32 = 156.0;
/// Width of the widest input tile.
pub const MAX_TILE_WIDTH: f32 = 320.0;
/// Height of a tile's name bar.
pub const TILE_NAME_HEIGHT: f32 = 22.0;
/// Vertical space one tile row needs besides its 16:9 thumbnail: the name
/// bar, the key row, and row spacing.
const TILE_ROW_CHROME: f32 = TILE_NAME_HEIGHT + 20.0 + 14.0;

/// Picks the tile grid for `count` inputs: the largest tiles (up to the
/// maximum) whose rows all fit `available_height`, else the densest grid of
/// minimum-width tiles (the bank scrolls). Returns `(columns, tile_width)`.
#[allow(clippy::cast_precision_loss)] // column and row counts are tiny
#[must_use]
pub fn bank_grid(
    available_width: f32,
    available_height: f32,
    count: usize,
    spacing: f32,
) -> (usize, f32) {
    let max_columns = dynamic_columns(available_width, spacing).min(count.max(1));
    let width_for = |columns: usize| {
        ((available_width - spacing * (columns as f32 - 1.0)) / columns as f32)
            .clamp(MIN_TILE_WIDTH, MAX_TILE_WIDTH)
            .floor()
    };
    (1..=max_columns)
        .map(|columns| (columns, width_for(columns)))
        .find(|(columns, width)| {
            let rows = count.max(1).div_ceil(*columns) as f32;
            rows * ((width * 9.0 / 16.0).round() + TILE_ROW_CHROME) <= available_height
        })
        .unwrap_or_else(|| (max_columns, width_for(max_columns)))
}

/// Returns the number of tile columns that fit the available width.
///
/// A width that is not finite (an unbounded layout) yields one column rather
/// than looping forever.
#[must_use]
pub fn dynamic_columns(available_width: f32, spacing: f32) -> usize {
    if !available_width.is_finite() {
        return 1;
    }
    let mut columns = 1;
    let mut occupied = MIN_TILE_WIDTH;
    while occupied + spacing + MIN_TILE_WIDTH <= available_width {
        columns += 1;
        occupied += spacing + MIN_TILE_WIDTH;
    }
    columns
}

/// Why moving the input at `index` one step is blocked by the neighbour it
/// would swap with, if that neighbour has its own padlock. The server refuses
/// any reorder that changes a locked input's position.
#[must_use]
pub fn neighbour_move_lock_reason(
    inputs: &[InputId],
    locks: &EditLocks,
    index: usize,
    direction: InputMoveDirection,
) -> Option<&'static str> {
    let neighbour = match direction {
        InputMoveDirection::Up => index.checked_sub(1)?,
        InputMoveDirection::Down => index + 1,
    };
    let neighbour = *inputs.get(neighbour)?;
    locks
        .is_input_locked(neighbour)
        .then_some(InputRefusal::NeighbourLocked.english())
}

/// Picks the monitor tap whose current frame shows exactly `input`, if any.
///
/// A tap frame is larger and more frequent than the input's own thumbnail
/// (Protocol 2.59), so a tile shows it in preference to the thumbnail. A
/// tile borrows a tap's frame only when that frame is fresh,
/// shows this input, and this input is the tap's realized source, so a tile
/// never shows another source's picture. Program wins when both match.
#[must_use]
pub fn thumbnail_tap(
    input: InputId,
    switcher: SwitcherState,
    frames: [Option<FrameFacts>; 2],
) -> Option<MonitorTap> {
    let wire = WireInputId::from_domain(input);
    [MonitorTap::Program, MonitorTap::Preview]
        .into_iter()
        .find(|tap| {
            let realized = match tap {
                MonitorTap::Preview => switcher.realized.preview,
                MonitorTap::Program => switcher.realized.program,
            };
            realized == input
                && frames[tap.index()].is_some_and(|frame| {
                    frame.input == wire
                        && picture_visible(frame.origin, frame.input, Some(wire), frame.age)
                })
        })
}

/// Short tag naming where a tile thumbnail came from.
#[must_use]
pub fn thumbnail_tag(tap: MonitorTap, origin: MonitorFrameOrigin) -> &'static str {
    match (tap, origin) {
        (MonitorTap::Program, MonitorFrameOrigin::Simulated) => Msg::ThumbPgmTapSim.en(),
        (MonitorTap::Preview, MonitorFrameOrigin::Simulated) => Msg::ThumbPvwTapSim.en(),
        (MonitorTap::Program, MonitorFrameOrigin::Native) => Msg::ThumbPgmTap.en(),
        (MonitorTap::Preview, MonitorFrameOrigin::Native) => Msg::ThumbPvwTap.en(),
    }
}

/// Session gates that apply to tile gestures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TileGates {
    pub preview: bool,
    pub transition: bool,
}

/// One muted line per disabled action group, so a greyed-out menu item is
/// explained without hovering it.
///
/// Remove shares the edit gate: when Rename and Move are unavailable their
/// note (the session or a padlock) covers Remove too, so Remove gets its own
/// note only for its own reasons, such as the input being on Program.
#[must_use]
pub fn tile_menu_notes(
    l: Locale,
    gates: TileGates,
    edit: bool,
    remove_blocked: Option<&str>,
    reasons: TileReasons,
) -> Vec<String> {
    let note = |msg, reason: &str| l.format(msg, &[("reason", Arg::Str(l.tr(reason)))]);
    let mut notes = Vec::new();
    if !gates.preview {
        notes.push(note(Msg::NotePreviewCutUnavailable, reasons.preview));
    } else if !gates.transition {
        notes.push(note(Msg::NoteCutUnavailable, reasons.cut));
    }
    if !edit {
        notes.push(note(Msg::NoteEditUnavailable, reasons.edit));
    } else if let Some(reason) = remove_blocked {
        notes.push(note(Msg::NoteRemoveUnavailable, reason));
    }
    notes
}

/// Why each tile action is unavailable, when it is.
#[derive(Clone, Copy)]
pub struct TileReasons {
    pub preview: &'static str,
    pub cut: &'static str,
    pub edit: &'static str,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        CaptureInputConfig, EngineIdentity, FadeToBlackPosition, FadeToBlackState,
        ImageInputConfig, InputColorLabel, InputLifecycleStatus, ManualTransitionKind,
        ManualTransitionPosition, OverlayBorderPreset, OverlayPositionPreset,
        OverlayTransitionKind, ScreenCaptureConfig, ScreenCaptureEntry, ScreenCaptureStatus,
        SlideshowPageStatus, StingerAudioPolicy, StingerMissingMediaFallback, StingerReadiness,
        TransitionFavoriteStatus, WireInputId, WireInputSource, WireLayerCrop, WireLayerEffect,
        WireLayerMask, WireStillSource,
    };
    use fm_types::{InputId, OutputScaling, ProjectId};

    use super::*;
    use crate::command_queue::PendingQueue;
    use crate::i18n::Language;
    use crate::{
        ActiveManualTransition, BusSelection, EditLocks, InputCategoryStatus,
        InputLifecycleOperation as Operation, ManualTransitionStatus, OverlayStatus, ProjectCursor,
        StillInputStatus, StingerStatus, SwitcherState,
    };

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn wire_input(value: u128) -> WireInputId {
        WireInputId::from_domain(input(value))
    }

    fn gate() -> InputGate {
        InputGate::from_control(ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        ))
    }

    #[allow(clippy::too_many_lines)] // complete replicated view fixture
    fn base_view() -> ClientView {
        let selection = BusSelection::new(input(1), input(2));
        let live = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        let mut still_inputs = BTreeMap::new();
        still_inputs.insert(
            input(2),
            StillInputStatus {
                source: WireStillSource::Image(ImageInputConfig::new(
                    "asset://slides.png",
                    OutputScaling::Fit,
                )),
                status: SlideshowPageStatus::default(),
                listing: None,
            },
        );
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
            inputs: vec![input(1), input(2), input(3), input(4)],
            input_names: vec![
                "Camera".into(),
                "Slides".into(),
                "Screen".into(),
                "Alias".into(),
            ],
            outputs: Vec::new(),
            input_audio_strips: Vec::new(),
            stingers: Vec::new(),
            streams: Vec::new(),
            recordings: Vec::new(),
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
            input_lifecycle: vec![
                InputLifecycleStatus {
                    category: Some(1),
                    color: Some(InputColorLabel::Red),
                    ..InputLifecycleStatus::default()
                },
                InputLifecycleStatus {
                    category: Some(2),
                    color: Some(InputColorLabel::Blue),
                    ..InputLifecycleStatus::default()
                },
                InputLifecycleStatus::default(),
                InputLifecycleStatus::default(),
            ],
            input_categories: vec![
                InputCategoryStatus {
                    id: 1,
                    name: "Cameras".into(),
                },
                InputCategoryStatus {
                    id: 2,
                    name: "Graphics".into(),
                },
            ],
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: fm_protocol::FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            scope_monitor: fm_protocol::WireScopeMonitorSettings::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: vec![fm_protocol::WireInputVideoDelay {
                input: wire_input(1),
                frames: 12,
            }],
            frozen_inputs: vec![wire_input(2)],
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
            still_inputs,
            paged: BTreeMap::new(),
            screen_capture_inputs: vec![ScreenCaptureEntry {
                input: wire_input(3),
                config: ScreenCaptureConfig::default(),
                status: ScreenCaptureStatus::default(),
            }],
            screen_capture_inventory: None,
            stream_targets: Vec::new(),
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    fn state() -> InputWorkflowState {
        InputWorkflowState::new().with_alias_inputs(vec![input(4)])
    }

    fn full_view() -> ClientView {
        let mut view = base_view();
        view.inputs = (1..=MAX_LIVE_INPUTS)
            .map(|value| input(u128::try_from(value).unwrap()))
            .collect();
        view.input_names = (1..=MAX_LIVE_INPUTS)
            .map(|value| format!("Input {value}"))
            .collect();
        view.input_lifecycle = vec![InputLifecycleStatus::default(); MAX_LIVE_INPUTS];
        view
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn session_gates_and_permission_refusals_follow_connection_view_then_permission() {
        let view = base_view();
        let state = state();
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
            let gate = InputGate::new(connection, true, SessionPermissions::all());
            for intent in [
                InputIntent::Freeze {
                    input: input(1),
                    frozen: true,
                },
                InputIntent::Rename {
                    input: input(3),
                    name: "Renamed".into(),
                },
                InputIntent::InputThumbnails { enabled: true },
            ] {
                assert_eq!(
                    gate.resolve(Some(&view), &state, intent),
                    Err(InputRefusal::Session(refusal))
                );
            }
            assert_eq!(
                gate.permission_refusal(ControlPermission::EditProject),
                Some(refusal)
            );
        }

        let no_view = InputGate::new(
            StudioConnectionStatus::Ready,
            false,
            SessionPermissions::all(),
        );
        assert_eq!(
            no_view.resolve(
                Some(&view),
                &state,
                InputIntent::Freeze {
                    input: input(1),
                    frozen: true,
                }
            ),
            Err(InputRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            gate().resolve(None, &state, InputIntent::InputThumbnails { enabled: true }),
            Err(InputRefusal::Session(Refusal::NotSynchronized))
        );

        let edit_denied = InputGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                edit_project: false,
                ..SessionPermissions::all()
            },
        );
        assert_eq!(
            edit_denied.resolve(
                Some(&view),
                &state,
                InputIntent::Rename {
                    input: input(3),
                    name: "Renamed".into()
                }
            ),
            Err(InputRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert_eq!(
            edit_denied.resolve(
                Some(&view),
                &state,
                InputIntent::Freeze {
                    input: input(1),
                    frozen: true
                }
            ),
            Ok(InputIntent::Freeze {
                input: input(1),
                frozen: true
            })
        );

        let transition_denied = InputGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                transition: false,
                ..SessionPermissions::all()
            },
        );
        assert_eq!(
            transition_denied.resolve(
                Some(&view),
                &state,
                InputIntent::Freeze {
                    input: input(1),
                    frozen: true
                }
            ),
            Err(InputRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );

        let preview_denied = InputGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                select_preview: false,
                ..SessionPermissions::all()
            },
        );
        assert_eq!(
            preview_denied.resolve(
                Some(&view),
                &state,
                InputIntent::CaptureStill { input: input(2) }
            ),
            Err(InputRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::SelectPreview
            )))
        );

        let no_permissions = InputGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::none(),
        );
        assert_eq!(
            no_permissions.resolve(
                Some(&view),
                &state,
                InputIntent::InputThumbnails { enabled: false }
            ),
            Ok(InputIntent::InputThumbnails { enabled: false })
        );
        assert!(
            no_permissions
                .intent_refusal(&InputIntent::Rename {
                    input: input(1),
                    name: "X".into()
                })
                .is_some()
        );

        let control = ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        )
        .with_manual_transition_in_flight(true)
        .with_transition_in_flight(true);
        let adapter = InputGate::from_control(control);
        assert_eq!(adapter.control_gate(), control);
        assert_eq!(
            adapter.resolve(
                Some(&view),
                &state,
                InputIntent::Freeze {
                    input: input(1),
                    frozen: true
                }
            ),
            Ok(InputIntent::Freeze {
                input: input(1),
                frozen: true
            })
        );
        assert_eq!(
            adapter.resolve(Some(&view), &state, InputIntent::Remove { input: input(3) }),
            Err(InputRefusal::Session(Refusal::TransitionInFlight))
        );

        assert_eq!(
            InputRefusal::ProjectLocked.english(),
            "the project is locked against edits"
        );
        assert_eq!(
            InputRefusal::ProjectLocked.text(Locale::new(Language::Spanish)),
            "el proyecto está bloqueado contra ediciones"
        );
        assert_eq!(
            InputRefusal::InUse(InputUsage::OnProgram).english(),
            "this input is on Program"
        );
        assert_eq!(
            InputRefusal::UnknownInput(input(9)).english(),
            "the input no longer exists"
        );
        assert_eq!(
            InputRefusal::Session(Refusal::NotSynchronized).english(),
            "project state is not synchronized yet"
        );
        assert_eq!(
            InputRefusal::from(Refusal::NoConnection),
            InputRefusal::Session(Refusal::NoConnection)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn move_and_rename_validate_edges_locks_names_and_map_payloads() {
        let view = base_view();
        let state = state();
        let moved = InputIntent::Move {
            input: input(2),
            direction: InputMoveDirection::Up,
        };
        assert_eq!(
            gate().resolve(Some(&view), &state, moved.clone()),
            Ok(moved.clone())
        );
        assert_eq!(
            moved.clone().command_payload(Some(&view)),
            Ok(Some(CommandPayload::ReorderInputs {
                inputs: vec![wire_input(2), wire_input(1), wire_input(3), wire_input(4)],
            }))
        );
        assert_eq!(
            input_move_payload(Some(&view), input(2), InputMoveDirection::Up),
            Ok(CommandPayload::ReorderInputs {
                inputs: vec![wire_input(2), wire_input(1), wire_input(3), wire_input(4)],
            })
        );
        assert_eq!(
            moved.clone().command_payload(None),
            Err(InputRefusal::Session(Refusal::NotSynchronized))
        );

        for (intent, refusal) in [
            (
                InputIntent::Move {
                    input: input(1),
                    direction: InputMoveDirection::Up,
                },
                InputRefusal::InputFirst,
            ),
            (
                InputIntent::Move {
                    input: input(4),
                    direction: InputMoveDirection::Down,
                },
                InputRefusal::InputLast,
            ),
            (
                InputIntent::Move {
                    input: input(9),
                    direction: InputMoveDirection::Down,
                },
                InputRefusal::UnknownInput(input(9)),
            ),
        ] {
            assert_eq!(gate().resolve(Some(&view), &state, intent), Err(refusal));
        }

        let mut locked_neighbor = view.clone();
        locked_neighbor.edit_locks.inputs.push(input(2));
        assert_eq!(
            gate().resolve(
                Some(&locked_neighbor),
                &state,
                InputIntent::Move {
                    input: input(3),
                    direction: InputMoveDirection::Up
                }
            ),
            Err(InputRefusal::NeighbourLocked)
        );
        assert_eq!(
            gate().resolve(
                Some(&locked_neighbor),
                &state,
                InputIntent::Move {
                    input: input(2),
                    direction: InputMoveDirection::Down
                }
            ),
            Err(InputRefusal::InputLocked)
        );
        let mut project_locked = view.clone();
        project_locked.edit_locks.project = true;
        assert_eq!(
            gate().resolve(
                Some(&project_locked),
                &state,
                InputIntent::Move {
                    input: input(2),
                    direction: InputMoveDirection::Down
                }
            ),
            Err(InputRefusal::ProjectLocked)
        );

        let rename = InputIntent::Rename {
            input: input(3),
            name: "Lower Third".into(),
        };
        assert_eq!(
            gate().resolve(Some(&view), &state, rename.clone()),
            Ok(rename.clone())
        );
        assert_eq!(
            rename.clone().command_payload(Some(&view)),
            Ok(Some(CommandPayload::RenameInput {
                input: wire_input(3),
                name: "Lower Third".into(),
            }))
        );
        assert_eq!(
            rename.clone().command_payload(None),
            Err(InputRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Rename {
                    input: input(1),
                    name: "Camera".into()
                }
            ),
            Err(InputRefusal::NameUnchanged)
        );
        for (name, refusal) in [
            (String::new(), InputRefusal::NameEmpty),
            ("   ".to_owned(), InputRefusal::NameEmpty),
            (
                "x".repeat(MAX_INPUT_NAME_BYTES + 1),
                InputRefusal::NameTooLong,
            ),
            ("Camera".to_owned(), InputRefusal::NameTaken),
        ] {
            assert_eq!(
                gate().resolve(
                    Some(&view),
                    &state,
                    InputIntent::Rename {
                        input: input(3),
                        name
                    }
                ),
                Err(refusal)
            );
        }
        let pending = InputWorkflowState {
            pending_adds: vec![(input(9), "Pending".into())],
            ..state.clone()
        };
        assert_eq!(
            gate().resolve(
                Some(&view),
                &pending,
                InputIntent::Rename {
                    input: input(3),
                    name: "Pending".into()
                }
            ),
            Err(InputRefusal::NameTaken)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &pending,
                InputIntent::Rename {
                    input: input(3),
                    name: "Fresh".into()
                }
            ),
            Ok(InputIntent::Rename {
                input: input(3),
                name: "Fresh".into()
            })
        );
        assert_eq!(
            gate().resolve(
                Some(&locked_neighbor),
                &state,
                InputIntent::Rename {
                    input: input(2),
                    name: "Renamed".into()
                }
            ),
            Err(InputRefusal::InputLocked)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Rename {
                    input: input(9),
                    name: "Ghost".into()
                }
            ),
            Err(InputRefusal::UnknownInput(input(9)))
        );
        assert!(moved.is_ordered());
        assert!(rename.is_ordered());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn freeze_still_and_video_delay_gate_validate_and_map_exactly() {
        let view = base_view();
        let state = state();
        let freeze = InputIntent::Freeze {
            input: input(1),
            frozen: true,
        };
        assert_eq!(
            gate().resolve(Some(&view), &state, freeze.clone()),
            Ok(freeze.clone())
        );
        assert_eq!(
            freeze.clone().command_payload(None),
            Ok(Some(CommandPayload::SetInputFreeze {
                input: wire_input(1),
                frozen: true,
            }))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Freeze {
                    input: input(9),
                    frozen: false
                }
            ),
            Err(InputRefusal::UnknownInput(input(9)))
        );
        let mut locked = view.clone();
        locked.edit_locks.project = true;
        locked.edit_locks.inputs.push(input(1));
        assert_eq!(
            gate().resolve(
                Some(&locked),
                &state,
                InputIntent::Freeze {
                    input: input(1),
                    frozen: false
                }
            ),
            Ok(InputIntent::Freeze {
                input: input(1),
                frozen: false
            })
        );

        let still = InputIntent::CaptureStill { input: input(2) };
        assert_eq!(
            gate().resolve(Some(&view), &state, still.clone()),
            Ok(still.clone())
        );
        assert_eq!(still.command_payload(Some(&view)), Ok(None));
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::CaptureStill { input: input(1) }
            ),
            Err(InputRefusal::NotFrozen)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::CaptureStill { input: input(9) }
            ),
            Err(InputRefusal::UnknownInput(input(9)))
        );
        assert_eq!(
            InputIntent::CaptureStill { input: input(2) }.command_payload(Some(&view)),
            Ok(None)
        );

        for frames in [0, 12, MAX_WIRE_INPUT_VIDEO_DELAY_FRAMES] {
            let delay = InputIntent::VideoDelay {
                input: input(3),
                frames,
            };
            assert_eq!(
                gate().resolve(Some(&view), &state, delay.clone()),
                Ok(delay.clone())
            );
            assert_eq!(
                delay.command_payload(None),
                Ok(Some(CommandPayload::SetInputVideoDelay {
                    input: wire_input(3),
                    frames,
                }))
            );
        }
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::VideoDelay {
                    input: input(3),
                    frames: MAX_WIRE_INPUT_VIDEO_DELAY_FRAMES + 1
                }
            ),
            Err(InputRefusal::InvalidVideoDelay)
        );
        assert_eq!(
            gate().resolve(
                Some(&locked),
                &state,
                InputIntent::VideoDelay {
                    input: input(1),
                    frames: 5
                }
            ),
            Err(InputRefusal::ProjectLocked)
        );
        let mut input_locked = view.clone();
        input_locked.edit_locks.inputs.push(input(3));
        assert_eq!(
            gate().resolve(
                Some(&input_locked),
                &state,
                InputIntent::VideoDelay {
                    input: input(3),
                    frames: 5
                }
            ),
            Err(InputRefusal::InputLocked)
        );
        assert!(
            !InputIntent::VideoDelay {
                input: input(3),
                frames: 1
            }
            .is_ordered()
        );
        assert!(
            InputIntent::VideoDelay {
                input: input(3),
                frames: 1
            }
            .is_replaceable()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn catalogue_add_and_remove_validate_ids_names_sources_limits_usage_and_locks() {
        let view = base_view();
        let state = state();
        let add = InputIntent::Add {
            input: input(5),
            name: "Bars".into(),
            source: LiveInputSource::Bars,
        };
        assert_eq!(
            gate().resolve(Some(&view), &state, add.clone()),
            Ok(add.clone())
        );
        assert_eq!(
            add.clone().command_payload(Some(&view)),
            Ok(Some(CommandPayload::AddInput {
                input: wire_input(5),
                name: "Bars".into(),
                source: LiveInputSource::Bars,
            }))
        );
        assert_eq!(
            add.clone().command_payload(None),
            Err(InputRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Add {
                    input: input(1),
                    name: "Fresh".into(),
                    source: LiveInputSource::Bars,
                }
            ),
            Err(InputRefusal::DuplicateInput(input(1)))
        );
        let pending = InputWorkflowState {
            pending_adds: vec![(input(5), "Pending".into())],
            ..state.clone()
        };
        assert_eq!(
            gate().resolve(Some(&view), &pending, add.clone()),
            Err(InputRefusal::DuplicateInput(input(5)))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &pending,
                InputIntent::Add {
                    input: input(6),
                    name: "Pending".into(),
                    source: LiveInputSource::Bars,
                }
            ),
            Err(InputRefusal::NameTaken)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Add {
                    input: input(6),
                    name: "  ".into(),
                    source: LiveInputSource::Bars,
                }
            ),
            Err(InputRefusal::NameEmpty)
        );
        assert_eq!(
            gate().resolve(Some(&full_view()), &state, add.clone()),
            Err(InputRefusal::InputLimit)
        );
        let mut project_locked = view.clone();
        project_locked.edit_locks.project = true;
        assert_eq!(
            gate().resolve(Some(&project_locked), &state, add.clone()),
            Err(InputRefusal::ProjectLocked)
        );

        let valid_alias = LiveInputSource::Alias {
            target: wire_input(1),
            crop: Some(WireLayerCrop {
                x: 0,
                y: 0,
                width: 320,
                height: 180,
            }),
            effects: vec![WireLayerEffect {
                name: "saturation".into(),
                parameters: vec![-25],
            }],
            opacity: 255,
            mask: Some(WireLayerMask {
                x: 10,
                y: 10,
                width: 100,
                height: 50,
                invert: false,
            }),
        };
        assert!(
            gate()
                .resolve(
                    Some(&view),
                    &state,
                    InputIntent::Add {
                        input: input(5),
                        name: "Alias copy".into(),
                        source: valid_alias.clone(),
                    }
                )
                .is_ok()
        );
        for (source, refusal) in [
            (
                LiveInputSource::NetworkStream(Box::new(NetworkStreamConfig::new(
                    "ftp://bad/live",
                ))),
                InputRefusal::InvalidSource,
            ),
            (
                LiveInputSource::Capture(Box::new(CaptureInputConfig::new(""))),
                InputRefusal::InvalidSource,
            ),
            (
                LiveInputSource::SystemAudio(Box::new(fm_protocol::SystemAudioConfig::new(
                    fm_protocol::SystemAudioBackend::Pulse,
                    "",
                ))),
                InputRefusal::InvalidSource,
            ),
            (
                LiveInputSource::Image(Box::new(ImageInputConfig::new(
                    "relative.png",
                    OutputScaling::Fit,
                ))),
                InputRefusal::InvalidSource,
            ),
            (
                LiveInputSource::Alias {
                    target: wire_input(9),
                    crop: None,
                    effects: Vec::new(),
                    opacity: 255,
                    mask: None,
                },
                InputRefusal::UnknownInput(input(9)),
            ),
            (
                LiveInputSource::Alias {
                    target: wire_input(1),
                    crop: Some(WireLayerCrop {
                        x: 0,
                        y: 0,
                        width: 0,
                        height: 100,
                    }),
                    effects: Vec::new(),
                    opacity: 255,
                    mask: None,
                },
                InputRefusal::InvalidSource,
            ),
            (
                LiveInputSource::Alias {
                    target: wire_input(1),
                    crop: None,
                    effects: vec![WireLayerEffect {
                        name: "bogus".into(),
                        parameters: Vec::new(),
                    }],
                    opacity: 255,
                    mask: None,
                },
                InputRefusal::InvalidEffects,
            ),
            (
                LiveInputSource::Alias {
                    target: wire_input(1),
                    crop: Some(WireLayerCrop {
                        x: 0,
                        y: 0,
                        width: 100,
                        height: 100,
                    }),
                    effects: Vec::new(),
                    opacity: 255,
                    mask: Some(WireLayerMask {
                        x: 90,
                        y: 0,
                        width: 20,
                        height: 20,
                        invert: false,
                    }),
                },
                InputRefusal::InvalidSource,
            ),
        ] {
            assert_eq!(
                gate().resolve(
                    Some(&view),
                    &state,
                    InputIntent::Add {
                        input: input(5),
                        name: "Bad source".into(),
                        source,
                    }
                ),
                Err(refusal)
            );
        }

        let remove = InputIntent::Remove { input: input(3) };
        assert_eq!(
            gate().resolve(Some(&view), &state, remove.clone()),
            Ok(remove.clone())
        );
        assert_eq!(
            remove.clone().command_payload(Some(&view)),
            Ok(Some(CommandPayload::RemoveInput {
                input: wire_input(3),
            }))
        );
        assert_eq!(
            remove.clone().command_payload(None),
            Err(InputRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            gate().resolve(Some(&view), &state, InputIntent::Remove { input: input(9) }),
            Err(InputRefusal::UnknownInput(input(9)))
        );
        assert_eq!(
            gate().resolve(Some(&view), &state, InputIntent::Remove { input: input(1) }),
            Err(InputRefusal::InUse(InputUsage::OnProgram))
        );
        assert_eq!(
            gate().resolve(Some(&view), &state, InputIntent::Remove { input: input(2) }),
            Err(InputRefusal::InUse(InputUsage::OnPreview))
        );
        assert_eq!(
            gate().resolve(
                Some(&project_locked),
                &state,
                InputIntent::Remove { input: input(3) }
            ),
            Err(InputRefusal::ProjectLocked)
        );
        let mut input_locked = view.clone();
        input_locked.edit_locks.inputs.push(input(3));
        assert_eq!(
            gate().resolve(
                Some(&input_locked),
                &state,
                InputIntent::Remove { input: input(3) }
            ),
            Err(InputRefusal::InputLocked)
        );
        let pending_removal = InputWorkflowState {
            pending_removals: vec![input(3)],
            ..state.clone()
        };
        assert_eq!(
            gate().resolve(
                Some(&view),
                &pending_removal,
                InputIntent::Remove { input: input(3) }
            ),
            Err(InputRefusal::RemovalPending)
        );

        let mut manual = view.clone();
        let position = ManualTransitionPosition::START;
        manual.switcher.desired_manual_transition =
            ManualTransitionStatus::Active(ActiveManualTransition {
                kind: ManualTransitionKind::Fade,
                from: input(3),
                to: input(4),
                interval_start: position,
                position,
            });
        assert_eq!(
            gate().resolve(
                Some(&manual),
                &state,
                InputIntent::Remove { input: input(3) }
            ),
            Err(InputRefusal::InUse(InputUsage::InTransition))
        );

        let mut stinger = view.clone();
        stinger.stingers.push(StingerStatus {
            slot: 1,
            media_input: input(3),
            preload: true,
            cut_point_frames: 15,
            audio_policy: StingerAudioPolicy::MixWithProgram,
            missing_media_fallback: StingerMissingMediaFallback::Cut,
            readiness: StingerReadiness::Ready,
        });
        assert_eq!(
            gate().resolve(
                Some(&stinger),
                &state,
                InputIntent::Remove { input: input(3) }
            ),
            Err(InputRefusal::InUse(InputUsage::StingerMedia))
        );

        let mut overlay_on_air = view.clone();
        overlay_on_air.desired_overlays.push(OverlayStatus {
            channel: 1,
            source: Some(input(3)),
            active: true,
            opacity: 0,
            transition: OverlayTransitionKind::Cut,
            duration_frames: 0,
            position: OverlayPositionPreset::FullFrame,
            border: OverlayBorderPreset::None,
            queued_sources: Vec::new(),
            included_outputs: Vec::new(),
        });
        assert_eq!(
            gate().resolve(
                Some(&overlay_on_air),
                &state,
                InputIntent::Remove { input: input(3) }
            ),
            Err(InputRefusal::InUse(InputUsage::OverlayOnAir))
        );

        let mut overlay_queued = view.clone();
        overlay_queued.desired_overlays.push(OverlayStatus {
            channel: 1,
            source: None,
            active: false,
            opacity: 0,
            transition: OverlayTransitionKind::Cut,
            duration_frames: 0,
            position: OverlayPositionPreset::FullFrame,
            border: OverlayBorderPreset::None,
            queued_sources: vec![input(3)],
            included_outputs: Vec::new(),
        });
        assert_eq!(
            gate().resolve(
                Some(&overlay_queued),
                &state,
                InputIntent::Remove { input: input(3) }
            ),
            Err(InputRefusal::InUse(InputUsage::OverlayQueued))
        );
        assert_eq!(
            gate().with_transition_in_flight(true).resolve(
                Some(&view),
                &state,
                InputIntent::Remove { input: input(3) }
            ),
            Err(InputRefusal::Session(Refusal::TransitionInFlight))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one lifecycle operation matrix
    fn lifecycle_operations_validate_against_view_locks_categories_and_usage() {
        let view = base_view();
        let state = state();
        let valid_duplicate = Operation::Duplicate {
            source: wire_input(1),
            input: wire_input(5),
            name: Some("Camera copy".into()),
        };
        let intent = InputIntent::from(valid_duplicate.clone());
        assert_eq!(
            gate().resolve(Some(&view), &state, intent.clone()),
            Ok(intent.clone())
        );
        assert_eq!(
            InputIntent::from(valid_duplicate.clone()).command_payload(Some(&view)),
            Ok(Some(CommandPayload::InputLifecycle(valid_duplicate)))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Lifecycle(Operation::Duplicate {
                    source: wire_input(9),
                    input: wire_input(5),
                    name: None,
                })
            ),
            Err(InputRefusal::UnknownInput(input(9)))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Lifecycle(Operation::Duplicate {
                    source: wire_input(1),
                    input: wire_input(2),
                    name: None,
                })
            ),
            Err(InputRefusal::DuplicateInput(input(2)))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Lifecycle(Operation::Duplicate {
                    source: wire_input(1),
                    input: wire_input(5),
                    name: Some("Camera".into()),
                })
            ),
            Err(InputRefusal::NameTaken)
        );
        assert_eq!(
            gate().resolve(
                Some(&full_view()),
                &state,
                InputIntent::Lifecycle(Operation::Duplicate {
                    source: wire_input(1),
                    input: wire_input(300),
                    name: None,
                })
            ),
            Err(InputRefusal::InputLimit)
        );
        let mut locked = view.clone();
        locked.edit_locks.inputs.push(input(1));
        assert!(
            gate()
                .resolve(
                    Some(&locked),
                    &state,
                    InputIntent::Lifecycle(Operation::Duplicate {
                        source: wire_input(1),
                        input: wire_input(5),
                        name: None,
                    })
                )
                .is_ok()
        );

        let replace = Operation::ReplaceSource {
            input: wire_input(3),
            source: WireInputSource::Generator {
                video: fm_protocol::WireGeneratorVideo::Bars,
                tone_hz: None,
            },
        };
        let replace_intent = InputIntent::Lifecycle(replace.clone());
        assert_eq!(
            gate().resolve(Some(&view), &state, replace_intent.clone()),
            Ok(replace_intent.clone())
        );
        assert_eq!(
            InputIntent::Lifecycle(replace.clone()).command_payload(Some(&view)),
            Ok(Some(CommandPayload::InputLifecycle(replace)))
        );
        for (source, refusal) in [
            (
                WireInputSource::Network {
                    endpoint: "ftp://bad/live".into(),
                },
                InputRefusal::InvalidSource,
            ),
            (
                WireInputSource::Media { uri: "   ".into() },
                InputRefusal::InvalidSource,
            ),
            (
                WireInputSource::Device {
                    stable_key: String::new(),
                },
                InputRefusal::InvalidSource,
            ),
            (
                WireInputSource::Image(ImageInputConfig::new("relative.png", OutputScaling::Fit)),
                InputRefusal::InvalidSource,
            ),
        ] {
            assert_eq!(
                gate().resolve(
                    Some(&view),
                    &state,
                    InputIntent::Lifecycle(Operation::ReplaceSource {
                        input: wire_input(3),
                        source,
                    })
                ),
                Err(refusal)
            );
        }
        assert_eq!(
            gate().resolve(
                Some(&locked),
                &state,
                InputIntent::Lifecycle(Operation::ReplaceSource {
                    input: wire_input(1),
                    source: WireInputSource::Replay,
                })
            ),
            Err(InputRefusal::InputLocked)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Lifecycle(Operation::ReplaceSource {
                    input: wire_input(9),
                    source: WireInputSource::Replay,
                })
            ),
            Err(InputRefusal::UnknownInput(input(9)))
        );

        let category_set = InputIntent::Lifecycle(Operation::SetCategory {
            input: wire_input(3),
            category: Some(1),
        });
        assert_eq!(
            gate().resolve(Some(&view), &state, category_set.clone()),
            Ok(category_set.clone())
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Lifecycle(Operation::SetCategory {
                    input: wire_input(3),
                    category: Some(99),
                })
            ),
            Err(InputRefusal::UnknownCategory(99))
        );
        for operation in [
            Operation::SetCategory {
                input: wire_input(3),
                category: None,
            },
            Operation::SetColor {
                input: wire_input(3),
                color: Some(InputColorLabel::Green),
            },
            Operation::SetColor {
                input: wire_input(3),
                color: None,
            },
            Operation::SetPaused {
                input: wire_input(3),
                paused: true,
            },
            Operation::SetPaused {
                input: wire_input(3),
                paused: false,
            },
        ] {
            let intent = InputIntent::Lifecycle(operation.clone());
            assert_eq!(
                gate().resolve(Some(&view), &state, intent.clone()),
                Ok(intent)
            );
            assert_eq!(
                InputIntent::Lifecycle(operation.clone()).command_payload(Some(&view)),
                Ok(Some(CommandPayload::InputLifecycle(operation)))
            );
        }
        assert_eq!(
            gate().resolve(
                Some(&locked),
                &state,
                InputIntent::Lifecycle(Operation::SetColor {
                    input: wire_input(1),
                    color: Some(InputColorLabel::Red),
                })
            ),
            Err(InputRefusal::InputLocked)
        );

        let close = InputIntent::Lifecycle(Operation::SetClosed {
            input: wire_input(3),
            closed: true,
        });
        assert_eq!(
            gate().resolve(Some(&view), &state, close.clone()),
            Ok(close.clone())
        );
        assert_eq!(
            InputIntent::Lifecycle(Operation::SetClosed {
                input: wire_input(3),
                closed: true,
            })
            .command_payload(Some(&view)),
            Ok(Some(CommandPayload::InputLifecycle(Operation::SetClosed {
                input: wire_input(3),
                closed: true,
            })))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Lifecycle(Operation::SetClosed {
                    input: wire_input(1),
                    closed: true,
                })
            ),
            Err(InputRefusal::InUse(InputUsage::OnProgram))
        );
        assert!(
            gate()
                .resolve(
                    Some(&view),
                    &state,
                    InputIntent::Lifecycle(Operation::SetClosed {
                        input: wire_input(2),
                        closed: true,
                    })
                )
                .is_ok()
        );
        assert!(
            gate()
                .resolve(
                    Some(&view),
                    &state,
                    InputIntent::Lifecycle(Operation::SetClosed {
                        input: wire_input(1),
                        closed: false,
                    })
                )
                .is_ok()
        );
        assert_eq!(
            gate().with_transition_in_flight(true).resolve(
                Some(&view),
                &state,
                InputIntent::Lifecycle(Operation::SetClosed {
                    input: wire_input(3),
                    closed: true,
                })
            ),
            Err(InputRefusal::Session(Refusal::TransitionInFlight))
        );
        assert!(
            gate()
                .with_transition_in_flight(true)
                .resolve(
                    Some(&view),
                    &state,
                    InputIntent::Lifecycle(Operation::SetClosed {
                        input: wire_input(3),
                        closed: false,
                    })
                )
                .is_ok()
        );

        let renamed_categories = vec![
            InputCategoryStatus {
                id: 1,
                name: "Sources".into(),
            },
            InputCategoryStatus {
                id: 2,
                name: "Graphics".into(),
            },
        ];
        let categories = InputIntent::Lifecycle(Operation::SetCategories {
            categories: renamed_categories.clone(),
        });
        assert_eq!(
            gate().resolve(Some(&view), &state, categories.clone()),
            Ok(categories.clone())
        );
        assert_eq!(
            InputIntent::Lifecycle(Operation::SetCategories {
                categories: renamed_categories,
            })
            .command_payload(Some(&view)),
            Ok(Some(CommandPayload::InputLifecycle(
                Operation::SetCategories {
                    categories: vec![
                        InputCategoryStatus {
                            id: 1,
                            name: "Sources".into(),
                        },
                        InputCategoryStatus {
                            id: 2,
                            name: "Graphics".into(),
                        },
                    ],
                }
            )))
        );
        for (categories, refusal) in [
            (
                vec![InputCategoryStatus {
                    id: 2,
                    name: "Graphics".into(),
                }],
                InputRefusal::CategoryInUse,
            ),
            (
                view.input_categories.clone(),
                InputRefusal::CategoriesUnchanged,
            ),
            (
                (1..=MAX_INPUT_CATEGORIES + 1)
                    .map(|id| InputCategoryStatus {
                        id: u32::try_from(id).unwrap(),
                        name: format!("Category {id}"),
                    })
                    .collect(),
                InputRefusal::CategoryLimit,
            ),
            (
                vec![InputCategoryStatus {
                    id: 1,
                    name: " ".into(),
                }],
                InputRefusal::CategoryNameEmpty,
            ),
            (
                vec![InputCategoryStatus {
                    id: 1,
                    name: "x".repeat(MAX_INPUT_CATEGORY_NAME_BYTES + 1),
                }],
                InputRefusal::CategoryNameTooLong,
            ),
            (
                vec![
                    InputCategoryStatus {
                        id: 1,
                        name: "Same".into(),
                    },
                    InputCategoryStatus {
                        id: 2,
                        name: "same".into(),
                    },
                ],
                InputRefusal::CategoryNameTaken,
            ),
            (
                vec![InputCategoryStatus {
                    id: 0,
                    name: "Zero".into(),
                }],
                InputRefusal::InvalidCategories,
            ),
            (
                vec![InputCategoryStatus {
                    id: 1,
                    name: "Bad\u{7}Name".into(),
                }],
                InputRefusal::InvalidCategories,
            ),
        ] {
            assert_eq!(
                gate().resolve(
                    Some(&view),
                    &state,
                    InputIntent::Lifecycle(Operation::SetCategories { categories })
                ),
                Err(refusal)
            );
        }
        let mut project_locked = view.clone();
        project_locked.edit_locks.project = true;
        assert_eq!(
            gate().resolve(
                Some(&project_locked),
                &state,
                InputIntent::Lifecycle(Operation::SetCategories {
                    categories: Vec::new(),
                })
            ),
            Err(InputRefusal::ProjectLocked)
        );

        let items = vec![
            ImportItemSpec {
                input: wire_input(5),
                name: Some("Opener".into()),
                uri: "/media/opener.mov".into(),
            },
            ImportItemSpec {
                input: wire_input(6),
                name: Some("Briefing".into()),
                uri: "asset://slides.pdf".into(),
            },
        ];
        let import = InputIntent::Lifecycle(Operation::Import {
            items: items.clone(),
        });
        assert_eq!(
            gate().resolve(Some(&view), &state, import.clone()),
            Ok(import.clone())
        );
        assert_eq!(
            InputIntent::Lifecycle(Operation::Import {
                items: items.clone(),
            })
            .command_payload(Some(&view)),
            Ok(Some(CommandPayload::InputLifecycle(Operation::Import {
                items: items.clone(),
            })))
        );
        for (items, refusal) in [
            (Vec::new(), InputRefusal::NoPaths),
            (
                vec![ImportItemSpec {
                    input: wire_input(5),
                    name: None,
                    uri: " ".into(),
                }],
                InputRefusal::InvalidSource,
            ),
            (
                vec![ImportItemSpec {
                    input: wire_input(5),
                    name: None,
                    uri: "x".repeat(MAX_INPUT_SOURCE_BYTES + 1),
                }],
                InputRefusal::PathTooLong,
            ),
            (
                vec![ImportItemSpec {
                    input: wire_input(1),
                    name: None,
                    uri: "/media/opener.mov".into(),
                }],
                InputRefusal::DuplicateInput(input(1)),
            ),
            (
                vec![
                    ImportItemSpec {
                        input: wire_input(5),
                        name: None,
                        uri: "/media/a.mov".into(),
                    },
                    ImportItemSpec {
                        input: wire_input(5),
                        name: None,
                        uri: "/media/b.mov".into(),
                    },
                ],
                InputRefusal::DuplicateInput(input(5)),
            ),
            (
                vec![ImportItemSpec {
                    input: wire_input(5),
                    name: Some("Camera".into()),
                    uri: "/media/a.mov".into(),
                }],
                InputRefusal::NameTaken,
            ),
            (
                vec![ImportItemSpec {
                    input: wire_input(5),
                    name: Some(" ".into()),
                    uri: "/media/a.mov".into(),
                }],
                InputRefusal::NameEmpty,
            ),
        ] {
            assert_eq!(
                gate().resolve(
                    Some(&view),
                    &state,
                    InputIntent::Lifecycle(Operation::Import { items })
                ),
                Err(refusal)
            );
        }
        let many_items = (0..=MAX_BATCH_IMPORT_ITEMS)
            .map(|index| ImportItemSpec {
                input: wire_input(1000 + u128::try_from(index).unwrap()),
                name: None,
                uri: "/media/clip.mov".into(),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::Lifecycle(Operation::Import { items: many_items })
            ),
            Err(InputRefusal::TooManyItems)
        );
        assert_eq!(
            gate().resolve(
                Some(&full_view()),
                &state,
                InputIntent::Lifecycle(Operation::Import {
                    items: vec![ImportItemSpec {
                        input: wire_input(300),
                        name: None,
                        uri: "/media/clip.mov".into(),
                    }]
                })
            ),
            Err(InputRefusal::ImportOverLimit)
        );

        let remove_batch = Operation::RemoveInputs {
            inputs: vec![wire_input(3), wire_input(4)],
        };
        let remove_intent = InputIntent::Lifecycle(remove_batch.clone());
        assert_eq!(
            gate().resolve(Some(&view), &state, remove_intent.clone()),
            Ok(remove_intent.clone())
        );
        assert_eq!(
            InputIntent::Lifecycle(remove_batch).command_payload(Some(&view)),
            Ok(Some(CommandPayload::InputLifecycle(
                Operation::RemoveInputs {
                    inputs: vec![wire_input(3), wire_input(4)],
                }
            )))
        );
        for (inputs, refusal) in [
            (Vec::new(), InputRefusal::StateDisallows),
            (
                vec![wire_input(3), wire_input(3)],
                InputRefusal::StateDisallows,
            ),
            (
                vec![wire_input(3), wire_input(9)],
                InputRefusal::UnknownInput(input(9)),
            ),
            (
                vec![wire_input(1)],
                InputRefusal::InUse(InputUsage::OnProgram),
            ),
        ] {
            assert_eq!(
                gate().resolve(
                    Some(&view),
                    &state,
                    InputIntent::Lifecycle(Operation::RemoveInputs { inputs })
                ),
                Err(refusal)
            );
        }
        assert_eq!(
            gate().resolve(
                Some(&locked),
                &state,
                InputIntent::Lifecycle(Operation::RemoveInputs {
                    inputs: vec![wire_input(1)]
                })
            ),
            Err(InputRefusal::InputLocked)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &pending_removal_state(&state, input(3)),
                InputIntent::Lifecycle(Operation::RemoveInputs {
                    inputs: vec![wire_input(3)]
                })
            ),
            Err(InputRefusal::RemovalPending)
        );
        assert_eq!(
            gate().with_transition_in_flight(true).resolve(
                Some(&view),
                &state,
                InputIntent::Lifecycle(Operation::RemoveInputs {
                    inputs: vec![wire_input(3)]
                })
            ),
            Err(InputRefusal::Session(Refusal::TransitionInFlight))
        );

        assert_eq!(
            InputIntent::Lifecycle(Operation::SetClosed {
                input: wire_input(9),
                closed: true
            })
            .command_payload(Some(&view)),
            Err(InputRefusal::UnknownInput(input(9)))
        );
        assert_eq!(
            InputIntent::Lifecycle(Operation::Duplicate {
                source: wire_input(1),
                input: wire_input(2),
                name: None
            })
            .command_payload(Some(&view)),
            Err(InputRefusal::DuplicateInput(input(2)))
        );
        assert_eq!(
            InputIntent::Lifecycle(Operation::SetCategories {
                categories: Vec::new()
            })
            .command_payload(None),
            Err(InputRefusal::Session(Refusal::NotSynchronized))
        );
    }

    fn pending_removal_state(state: &InputWorkflowState, input: InputId) -> InputWorkflowState {
        InputWorkflowState {
            pending_removals: vec![input],
            ..state.clone()
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn requests_alias_effects_screen_capture_page_and_media_list_map_cleanly() {
        let view = base_view();
        let state = state();

        let request = InputIntent::RequestAliasEffects { input: input(4) };
        assert_eq!(
            gate().resolve(Some(&view), &state, request.clone()),
            Ok(request.clone())
        );
        assert_eq!(request.clone().command_payload(Some(&view)), Ok(None));
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::RequestAliasEffects { input: input(1) }
            ),
            Err(InputRefusal::StateDisallows)
        );
        assert!(
            gate()
                .resolve(
                    Some(&view),
                    &InputWorkflowState::new(),
                    InputIntent::RequestAliasEffects { input: input(1) }
                )
                .is_ok()
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::RequestAliasEffects { input: input(9) }
            ),
            Err(InputRefusal::UnknownInput(input(9)))
        );
        assert_eq!(
            InputIntent::RequestAliasEffects { input: input(9) }.command_payload(Some(&view)),
            Err(InputRefusal::UnknownInput(input(9)))
        );

        let effects = vec![WireLayerEffect {
            name: "saturation".into(),
            parameters: vec![-50],
        }];
        let set_effects = InputIntent::SetAliasEffects {
            input: input(4),
            effects: effects.clone(),
        };
        assert_eq!(
            gate().resolve(Some(&view), &state, set_effects.clone()),
            Ok(set_effects.clone())
        );
        assert_eq!(
            InputIntent::SetAliasEffects {
                input: input(4),
                effects: effects.clone(),
            }
            .command_payload(None),
            Ok(Some(CommandPayload::SetAliasEffects {
                input: wire_input(4),
                effects: effects.clone(),
            }))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::SetAliasEffects {
                    input: input(1),
                    effects: effects.clone(),
                }
            ),
            Err(InputRefusal::StateDisallows)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::SetAliasEffects {
                    input: input(9),
                    effects: effects.clone(),
                }
            ),
            Err(InputRefusal::UnknownInput(input(9)))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::SetAliasEffects {
                    input: input(4),
                    effects: vec![WireLayerEffect {
                        name: "bogus".into(),
                        parameters: Vec::new(),
                    }],
                }
            ),
            Err(InputRefusal::InvalidEffects)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::SetAliasEffects {
                    input: input(4),
                    effects: vec![effects[0].clone(); MAX_SCENE_LAYER_EFFECTS + 1],
                }
            ),
            Err(InputRefusal::InvalidEffects)
        );
        let mut locked = view.clone();
        locked.edit_locks.inputs.push(input(4));
        assert_eq!(
            gate().resolve(
                Some(&locked),
                &state,
                InputIntent::SetAliasEffects {
                    input: input(4),
                    effects,
                }
            ),
            Err(InputRefusal::InputLocked)
        );

        let pick = InputIntent::PickScreenCapture { input: input(3) };
        assert_eq!(
            gate().resolve(Some(&view), &state, pick.clone()),
            Ok(pick.clone())
        );
        assert_eq!(pick.command_payload(Some(&view)), Ok(None));
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::PickScreenCapture { input: input(1) }
            ),
            Err(InputRefusal::StateDisallows)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::PickScreenCapture { input: input(9) }
            ),
            Err(InputRefusal::UnknownInput(input(9)))
        );

        for request in [
            InputIntent::RequestCaptureDevices,
            InputIntent::RequestSystemAudioDevices,
            InputIntent::RequestScreenCaptureTargets,
        ] {
            assert_eq!(
                gate().resolve(Some(&view), &state, request.clone()),
                Ok(request.clone())
            );
            assert_eq!(request.clone().command_payload(Some(&view)), Ok(None));
            assert_eq!(
                InputGate::new(
                    StudioConnectionStatus::Ready,
                    true,
                    SessionPermissions::none()
                )
                .resolve(Some(&view), &state, request),
                Err(InputRefusal::Session(Refusal::PermissionDenied(
                    ControlPermission::EditProject
                )))
            );
        }

        let navigate = InputIntent::PageNavigate {
            input: input(2),
            navigation: PagedNavigation::Next,
        };
        assert_eq!(
            gate().resolve(Some(&view), &state, navigate.clone()),
            Ok(navigate.clone())
        );
        assert_eq!(
            navigate.clone().command_payload(Some(&view)),
            Ok(Some(CommandPayload::PageNavigate {
                input: wire_input(2),
                navigation: PagedNavigation::Next,
            }))
        );
        assert_eq!(
            InputIntent::PageNavigate {
                input: input(2),
                navigation: PagedNavigation::Goto(MAX_PAGED_PAGES),
            }
            .command_payload(Some(&view)),
            Ok(Some(CommandPayload::PageNavigate {
                input: wire_input(2),
                navigation: PagedNavigation::Goto(MAX_PAGED_PAGES),
            }))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::PageNavigate {
                    input: input(2),
                    navigation: PagedNavigation::Goto(MAX_PAGED_PAGES),
                }
            ),
            Err(InputRefusal::StateDisallows)
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::PageNavigate {
                    input: input(9),
                    navigation: PagedNavigation::First,
                }
            ),
            Err(InputRefusal::UnknownInput(input(9)))
        );
        assert_eq!(
            InputGate::new(
                StudioConnectionStatus::Ready,
                true,
                SessionPermissions {
                    transition: false,
                    ..SessionPermissions::all()
                }
            )
            .resolve(Some(&view), &state, navigate),
            Err(InputRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );

        let item = fm_protocol::MediaListItemSpec {
            id: 1,
            uri: "asset://clip.mp4".into(),
            title: None,
            mark_in: 0,
            mark_out: None,
        };
        let create = InputIntent::MediaList {
            input: input(5),
            operation: MediaListOperation::Create {
                name: "Playlist".into(),
                items: vec![item.clone()],
                options: fm_protocol::MediaListOptionsSpec::default(),
            },
        };
        assert_eq!(
            gate().resolve(Some(&view), &state, create.clone()),
            Ok(create.clone())
        );
        assert_eq!(
            create.command_payload(Some(&view)),
            Ok(Some(CommandPayload::MediaList {
                input: wire_input(5),
                operation: MediaListOperation::Create {
                    name: "Playlist".into(),
                    items: vec![item.clone()],
                    options: fm_protocol::MediaListOptionsSpec::default(),
                },
            }))
        );
        assert_eq!(
            gate().resolve(
                Some(&view),
                &state,
                InputIntent::MediaList {
                    input: input(1),
                    operation: MediaListOperation::Create {
                        name: "Playlist".into(),
                        items: vec![item.clone()],
                        options: fm_protocol::MediaListOptionsSpec::default(),
                    },
                }
            ),
            Err(InputRefusal::DuplicateInput(input(1)))
        );
        let set = InputIntent::MediaList {
            input: input(3),
            operation: MediaListOperation::Set {
                items: vec![item],
                options: fm_protocol::MediaListOptionsSpec::default(),
                active: None,
            },
        };
        assert_eq!(
            gate().resolve(Some(&view), &state, set.clone()),
            Ok(set.clone())
        );
        let step = InputIntent::MediaList {
            input: input(3),
            operation: MediaListOperation::Navigate(fm_protocol::MediaListNavigation::Next),
        };
        assert_eq!(
            gate().resolve(Some(&view), &state, step.clone()),
            Ok(step.clone())
        );
        assert_eq!(
            step.clone().command_payload(Some(&view)),
            Ok(Some(CommandPayload::MediaList {
                input: wire_input(3),
                operation: MediaListOperation::Navigate(fm_protocol::MediaListNavigation::Next),
            }))
        );
        assert_eq!(
            gate()
                .with_transition_in_flight(true)
                .resolve(Some(&view), &state, step.clone()),
            Ok(step.clone())
        );
        assert_eq!(
            InputGate::new(
                StudioConnectionStatus::Ready,
                true,
                SessionPermissions {
                    edit_project: false,
                    ..SessionPermissions::all()
                }
            )
            .resolve(
                Some(&view),
                &state,
                InputIntent::MediaList {
                    input: input(3),
                    operation: MediaListOperation::Navigate(fm_protocol::MediaListNavigation::Next),
                }
            ),
            Ok(InputIntent::MediaList {
                input: input(3),
                operation: MediaListOperation::Navigate(fm_protocol::MediaListNavigation::Next),
            })
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn coalescing_merges_only_adjacent_replaceable_values_and_preserves_order() {
        let mut delay = InputIntent::VideoDelay {
            input: input(1),
            frames: 10,
        };
        assert!(coalesce_adjacent(
            &mut delay,
            &InputIntent::VideoDelay {
                input: input(1),
                frames: 25,
            }
        ));
        assert_eq!(
            delay,
            InputIntent::VideoDelay {
                input: input(1),
                frames: 25,
            }
        );
        assert!(!coalesce_adjacent(
            &mut delay,
            &InputIntent::VideoDelay {
                input: input(2),
                frames: 30,
            }
        ));
        assert_eq!(
            delay,
            InputIntent::VideoDelay {
                input: input(1),
                frames: 25,
            }
        );
        assert!(!coalesce_adjacent(
            &mut delay,
            &InputIntent::Rename {
                input: input(1),
                name: "Camera".into(),
            }
        ));

        let mut rename = InputIntent::Rename {
            input: input(1),
            name: "One".into(),
        };
        assert!(!coalesce_adjacent(
            &mut rename,
            &InputIntent::Rename {
                input: input(1),
                name: "Two".into(),
            }
        ));
        assert_eq!(
            rename,
            InputIntent::Rename {
                input: input(1),
                name: "One".into(),
            }
        );

        let mut thumbnails = InputIntent::InputThumbnails { enabled: true };
        assert!(coalesce_adjacent(
            &mut thumbnails,
            &InputIntent::InputThumbnails { enabled: false }
        ));
        assert_eq!(thumbnails, InputIntent::InputThumbnails { enabled: false });
        assert!(!coalesce_adjacent(
            &mut thumbnails,
            &InputIntent::RequestCaptureDevices
        ));

        let mut alias_request = InputIntent::RequestAliasEffects { input: input(4) };
        assert!(!coalesce_adjacent(
            &mut alias_request,
            &InputIntent::RequestAliasEffects { input: input(4) }
        ));
        let mut still_request = InputIntent::CaptureStill { input: input(2) };
        assert!(!coalesce_adjacent(
            &mut still_request,
            &InputIntent::CaptureStill { input: input(2) }
        ));
        let mut capture_request = InputIntent::RequestCaptureDevices;
        assert!(coalesce_adjacent(
            &mut capture_request,
            &InputIntent::RequestCaptureDevices
        ));
        assert!(!coalesce_adjacent(
            &mut capture_request,
            &InputIntent::RequestSystemAudioDevices
        ));
        let mut audio_request = InputIntent::RequestSystemAudioDevices;
        assert!(coalesce_adjacent(
            &mut audio_request,
            &InputIntent::RequestSystemAudioDevices
        ));
        let mut targets_request = InputIntent::RequestScreenCaptureTargets;
        assert!(coalesce_adjacent(
            &mut targets_request,
            &InputIntent::RequestScreenCaptureTargets
        ));

        for intent in [
            InputIntent::Freeze {
                input: input(1),
                frozen: true,
            },
            InputIntent::CaptureStill { input: input(2) },
            InputIntent::RequestAliasEffects { input: input(4) },
            InputIntent::SetAliasEffects {
                input: input(4),
                effects: Vec::new(),
            },
            InputIntent::Add {
                input: input(5),
                name: "Bars".into(),
                source: LiveInputSource::Bars,
            },
            InputIntent::Remove { input: input(3) },
            InputIntent::PageNavigate {
                input: input(2),
                navigation: PagedNavigation::Next,
            },
        ] {
            assert!(intent.is_ordered() || !intent.is_command());
            assert!(!intent.is_replaceable());
        }
        assert!(
            InputIntent::SetAliasEffects {
                input: input(4),
                effects: Vec::new(),
            }
            .is_ordered()
        );
        assert!(InputIntent::RequestCaptureDevices.is_replaceable());
        assert!(!InputIntent::RequestCaptureDevices.is_command());
        assert!(!InputIntent::InputThumbnails { enabled: true }.is_command());

        let trace = [
            InputIntent::VideoDelay {
                input: input(1),
                frames: 10,
            },
            InputIntent::VideoDelay {
                input: input(1),
                frames: 25,
            },
            InputIntent::Rename {
                input: input(1),
                name: "One".into(),
            },
            InputIntent::Rename {
                input: input(1),
                name: "Two".into(),
            },
            InputIntent::VideoDelay {
                input: input(1),
                frames: 30,
            },
            InputIntent::VideoDelay {
                input: input(1),
                frames: 40,
            },
            InputIntent::InputThumbnails { enabled: true },
            InputIntent::InputThumbnails { enabled: false },
            InputIntent::RequestCaptureDevices,
            InputIntent::RequestCaptureDevices,
            InputIntent::Freeze {
                input: input(1),
                frozen: true,
            },
            InputIntent::Freeze {
                input: input(1),
                frozen: false,
            },
        ];
        let run = || {
            let mut queue = PendingQueue::new(8);
            for intent in trace.clone() {
                assert_eq!(
                    queue.push_with(intent, |tail, incoming| {
                        coalesce_adjacent(tail, incoming)
                    }),
                    Ok(())
                );
            }
            queue.drain().collect::<Vec<_>>()
        };
        let expected = vec![
            InputIntent::VideoDelay {
                input: input(1),
                frames: 25,
            },
            InputIntent::Rename {
                input: input(1),
                name: "One".into(),
            },
            InputIntent::Rename {
                input: input(1),
                name: "Two".into(),
            },
            InputIntent::VideoDelay {
                input: input(1),
                frames: 40,
            },
            InputIntent::InputThumbnails { enabled: false },
            InputIntent::RequestCaptureDevices,
            InputIntent::Freeze {
                input: input(1),
                frozen: true,
            },
            InputIntent::Freeze {
                input: input(1),
                frozen: false,
            },
        ];
        assert_eq!(run(), expected);
        assert_eq!(run(), run());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn helpers_allocate_fresh_ids_and_runs_are_deterministic() {
        let view = base_view();
        assert_eq!(next_free_input_id(&view.inputs), Some(input(5)));
        assert_eq!(
            allocate_input_ids(&view.inputs, 3),
            Some(vec![input(5), input(6), input(7)])
        );
        assert_eq!(allocate_input_ids(&[], 0), Some(Vec::new()));
        let pending = InputWorkflowState {
            pending_adds: vec![(input(9), "Pending".into())],
            pending_removals: vec![input(3)],
            ..InputWorkflowState::new()
        };
        assert_eq!(pending.adds_in_flight(), 1);
        assert!(pending.is_removal_pending(input(3)));
        assert!(!pending.is_removal_pending(input(4)));
        assert_eq!(
            pending.taken_ids(&view),
            vec![input(1), input(2), input(3), input(4), input(9)]
        );
        assert_eq!(
            pending.taken_names(&view),
            vec!["Camera", "Slides", "Screen", "Alias", "Pending"]
        );
        assert_eq!(
            InputIntent::Lifecycle(Operation::SetCategories {
                categories: Vec::new()
            })
            .permission(),
            Some(ControlPermission::EditProject)
        );

        let intents = vec![
            InputIntent::Move {
                input: input(2),
                direction: InputMoveDirection::Up,
            },
            InputIntent::Rename {
                input: input(3),
                name: "Screen renamed".into(),
            },
            InputIntent::Freeze {
                input: input(1),
                frozen: true,
            },
            InputIntent::CaptureStill { input: input(2) },
            InputIntent::VideoDelay {
                input: input(3),
                frames: 20,
            },
            InputIntent::Lifecycle(Operation::SetCategory {
                input: wire_input(3),
                category: Some(1),
            }),
            InputIntent::Lifecycle(Operation::SetPaused {
                input: wire_input(3),
                paused: true,
            }),
            InputIntent::Lifecycle(Operation::SetClosed {
                input: wire_input(1),
                closed: true,
            }),
            InputIntent::Lifecycle(Operation::SetClosed {
                input: wire_input(2),
                closed: true,
            }),
            InputIntent::Add {
                input: input(5),
                name: "Bars".into(),
                source: LiveInputSource::Bars,
            },
            InputIntent::Remove { input: input(3) },
            InputIntent::RequestAliasEffects { input: input(4) },
            InputIntent::SetAliasEffects {
                input: input(4),
                effects: Vec::new(),
            },
            InputIntent::PickScreenCapture { input: input(3) },
            InputIntent::PageNavigate {
                input: input(2),
                navigation: PagedNavigation::Goto(1),
            },
            InputIntent::RequestCaptureDevices,
            InputIntent::InputThumbnails { enabled: true },
        ];
        let run = || {
            let view = base_view();
            let state = state();
            intents
                .clone()
                .into_iter()
                .map(|intent| {
                    let resolved = gate().resolve(Some(&view), &state, intent.clone());
                    let payload = resolved
                        .clone()
                        .map_or(Err(InputRefusal::StateDisallows), |accepted| {
                            accepted.command_payload(Some(&view))
                        });
                    (resolved, payload)
                })
                .collect::<Vec<_>>()
        };
        let first = run();
        assert_eq!(first, run());
        assert!(first[0].0.is_ok());
        assert!(first[1].0.is_ok());
        assert!(first[2].0.is_ok());
        assert_eq!(
            first[3].0,
            Ok(InputIntent::CaptureStill { input: input(2) })
        );
        assert_eq!(first[3].1, Ok(None));
        assert!(first[4].0.is_ok());
        assert!(first[5].0.is_ok());
        assert!(first[6].0.is_ok());
        assert_eq!(first[7].0, Err(InputRefusal::InUse(InputUsage::OnProgram)));
        assert!(first[8].0.is_ok());
        assert!(first[9].0.is_ok());
        assert!(first[10].0.is_ok());
        assert!(first[11].0.is_ok());
        assert!(first[12].0.is_ok());
        assert!(first[13].0.is_ok());
        assert!(first[14].0.is_ok());
        assert_eq!(first[15].1, Ok(None));
        assert_eq!(first[16].1, Ok(None));
    }

    #[test]
    fn pasted_paths_and_import_limits_are_checked_before_sending() {
        let text = "  /media/a.mov \n\n\"/media/b c.mp4\"\n'/media/d.wav'\n/media/a.mov\r\n  \n";
        assert_eq!(
            parse_import_paths(text),
            ["/media/a.mov", "/media/b c.mp4", "/media/d.wav"]
        );
        assert_eq!(parse_import_paths("\n  \n"), Vec::<String>::new());
        let paths = |count: usize| -> Vec<String> {
            (0..count).map(|index| format!("/m/{index}.mov")).collect()
        };
        assert_eq!(
            import_problem(&[], 0),
            Some(InputRefusal::NoPaths.english())
        );
        assert_eq!(import_problem(&paths(3), 10), None);
        assert_eq!(
            import_problem(&paths(MAX_BATCH_IMPORT_ITEMS + 1), 0),
            Some(InputRefusal::TooManyItems.english())
        );
        assert_eq!(
            import_problem(&paths(2), MAX_LIVE_INPUTS - 1),
            Some(InputRefusal::ImportOverLimit.english())
        );
        assert_eq!(
            import_problem(&["x".repeat(MAX_INPUT_SOURCE_BYTES + 1)], 0),
            Some(InputRefusal::PathTooLong.english())
        );
    }

    #[test]
    fn bank_filters_and_lifecycle_badges_describe_inputs() {
        let filed = |category: Option<u32>| InputLifecycleStatus {
            category,
            ..InputLifecycleStatus::default()
        };
        assert!(BankFilter::All.shows(filed(Some(2))));
        assert!(BankFilter::All.shows(filed(None)));
        assert!(BankFilter::Category(2).shows(filed(Some(2))));
        assert!(!BankFilter::Category(2).shows(filed(Some(3))));
        assert!(!BankFilter::Category(2).shows(filed(None)));
        assert!(BankFilter::Uncategorised.shows(filed(None)));
        assert!(!BankFilter::Uncategorised.shows(filed(Some(1))));
        let categories = [InputCategoryStatus {
            id: 1,
            name: "Cameras".into(),
        }];
        assert_eq!(
            BankFilter::Category(1).reconciled(&categories),
            BankFilter::Category(1)
        );
        assert_eq!(
            BankFilter::Category(2).reconciled(&categories),
            BankFilter::All
        );
        assert_eq!(
            BankFilter::Uncategorised.reconciled(&categories),
            BankFilter::Uncategorised
        );
        assert_eq!(BankFilter::Uncategorised.reconciled(&[]), BankFilter::All);

        let status = InputLifecycleStatus {
            paused: true,
            closed: true,
            offline: Some(InputOfflineReason::SourceMissing),
            ..InputLifecycleStatus::default()
        };
        let badges = lifecycle_badges(status);
        assert_eq!(
            badges,
            [
                LifecycleBadge::Offline(InputOfflineReason::SourceMissing),
                LifecycleBadge::Closed,
                LifecycleBadge::Paused,
            ]
        );
        let line = tile_status_line(
            Locale::ENGLISH,
            "Clip",
            InputLifecycleStatus {
                category: Some(4),
                ..status
            },
            &[InputCategoryStatus {
                id: 4,
                name: "Playback".into(),
            }],
        );
        assert_eq!(
            line,
            "Clip · Playback · SOURCE OFFLINE (source_missing) · CLOSED · PAUSED"
        );
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            LifecycleBadge::Offline(InputOfflineReason::DeviceUnavailable).detail(spanish),
            "SIN SEÑAL (device_unavailable)"
        );
        assert_eq!(
            tile_status_line(Locale::ENGLISH, "Cam", filed(Some(9)), &[]),
            "Cam"
        );
        let mut view = base_view();
        view.inputs = vec![input(1), input(2), input(3)];
        view.input_lifecycle = vec![filed(Some(2)), filed(None), filed(Some(1))];
        assert_eq!(visible_inputs(&view, BankFilter::All), vec![0, 1, 2]);
        assert_eq!(visible_inputs(&view, BankFilter::Category(2)), vec![0]);
        assert_eq!(visible_inputs(&view, BankFilter::Uncategorised), vec![1]);
    }

    #[test]
    fn category_helpers_validate_and_number_categories() {
        let category = |id: u32, name: &str| InputCategoryStatus {
            id,
            name: name.to_owned(),
        };
        let others = ["Cameras", "Graphics"];
        assert_eq!(category_name_problem("Playback", others), None);
        assert_eq!(
            category_name_problem(" cameras ", others),
            Some(Msg::LcReasonCategoryTaken.en())
        );
        assert_eq!(
            category_name_problem("  ", others),
            Some(Msg::ReasonNameEmpty.en())
        );
        assert_eq!(
            category_name_problem(&"x".repeat(MAX_INPUT_CATEGORY_NAME_BYTES + 1), others),
            Some(Msg::LcReasonCategoryNameTooLong.en())
        );
        assert_eq!(
            next_category_id(&[category(2, "A"), category(5, "B")]),
            Some(6)
        );
        assert_eq!(next_category_id(&[]), Some(1));
        let current = [category(1, "Cameras")];
        assert_eq!(
            categories_problem(&current, &current),
            Some(Msg::LcReasonCategoriesUnchanged.en())
        );
        assert_eq!(
            categories_problem(&[category(1, " Cameras ")], &current),
            Some(Msg::LcReasonCategoriesUnchanged.en())
        );
        assert_eq!(categories_problem(&[category(1, "Cams")], &current), None);
        assert_eq!(categories_problem(&[], &current), None);
        assert_eq!(
            categories_problem(&[category(1, "A"), category(2, "a")], &current),
            Some(Msg::LcReasonCategoryTaken.en())
        );
        let many: Vec<InputCategoryStatus> = (1..=u32::try_from(MAX_INPUT_CATEGORIES).unwrap() + 1)
            .map(|id| category(id, &format!("C{id}")))
            .collect();
        assert_eq!(
            categories_problem(&many, &current),
            Some(Msg::LcReasonCategoryLimit.en())
        );
        assert_eq!(
            trimmed_categories(&[category(1, " Cams ")]),
            vec![category(1, "Cams")]
        );
        let mut view = base_view();
        view.input_lifecycle = vec![InputLifecycleStatus {
            category: Some(1),
            ..InputLifecycleStatus::default()
        }];
        assert!(category_in_use(&view, 1));
        assert!(!category_in_use(&view, 2));
    }

    #[test]
    fn source_kinds_and_input_drafts_keep_their_labels() {
        assert_eq!(SourceKind::ALL.len(), 7);
        assert_eq!(SourceKind::Solid.key(), Msg::LcSourceSolid);
        assert_eq!(SourceKind::Media.hover(), Msg::LcSourceMediaHover);
        assert_eq!(
            SourceKind::Media.field_hover(),
            Some(Msg::LcSourceMediaFieldHover)
        );
        assert_eq!(SourceKind::Solid.field_hover(), None);
        let categories = CategoriesDraft {
            rows: Vec::new(),
            new_name: "Cams".into(),
        };
        assert_eq!(categories.new_name, "Cams");
        let import = ImportDraft::default();
        assert!(import.text.is_empty() && !import.focus_pending);
    }

    #[test]
    fn replacement_drafts_build_each_source_kind() {
        let mut draft = ReplaceDraft::new(input(1), "Camera 1");
        assert_eq!(draft.name, "Camera 1");
        assert_eq!(draft.kind, SourceKind::Solid);
        assert_eq!(draft.color, DEFAULT_SOLID_COLOUR);
        assert_eq!(
            draft.source(),
            Ok(WireInputSource::Generator {
                video: fm_protocol::WireGeneratorVideo::Solid {
                    rgba: [20, 60, 140, 255],
                },
                tone_hz: None,
            })
        );
        draft.color = InputColour::new(1, 2, 3);
        assert_eq!(
            draft.source(),
            Ok(WireInputSource::Generator {
                video: fm_protocol::WireGeneratorVideo::Solid {
                    rgba: [1, 2, 3, 255],
                },
                tone_hz: None,
            })
        );
        draft.kind = SourceKind::Bars;
        assert_eq!(
            draft.source(),
            Ok(WireInputSource::Generator {
                video: fm_protocol::WireGeneratorVideo::Bars,
                tone_hz: None,
            })
        );
        draft.kind = SourceKind::Media;
        assert_eq!(draft.source(), Err(Msg::LcReasonSourceEmpty.en()));
        draft.text = "  /media/clip.mov ".into();
        assert_eq!(
            draft.source(),
            Ok(WireInputSource::Media {
                uri: "/media/clip.mov".into(),
            })
        );
        draft.kind = SourceKind::Device;
        assert_eq!(
            draft.source(),
            Ok(WireInputSource::Device {
                stable_key: "/media/clip.mov".into(),
            })
        );
        draft.kind = SourceKind::Network;
        draft.text = "x".repeat(MAX_INPUT_SOURCE_BYTES + 1);
        assert_eq!(draft.source(), Err(Msg::LcReasonSourceTooLong.en()));
        draft.kind = SourceKind::SystemAudio;
        assert!(matches!(
            draft.source(),
            Ok(WireInputSource::SystemAudio(_))
        ));
        draft.kind = SourceKind::ScreenCapture;
        draft.screen_capture.config =
            ScreenCaptureConfig::new(fm_protocol::ScreenCaptureTarget::Screen { index: 0 });
        assert!(matches!(
            draft.source(),
            Ok(WireInputSource::ScreenCapture(_))
        ));
        draft.screen_capture.config.audio = fm_protocol::ScreenCaptureAudio::Application;
        assert_eq!(draft.source(), Err(Msg::ScReasonAudio.en()));
    }

    fn frame(input_value: u128, origin: MonitorFrameOrigin, age_ms: u64) -> FrameFacts {
        FrameFacts {
            origin,
            input: wire_input(input_value),
            width: 640,
            height: 360,
            age: std::time::Duration::from_millis(age_ms),
        }
    }

    fn switcher(program: u128, preview: u128) -> SwitcherState {
        let selection = BusSelection::new(input(program), input(preview));
        SwitcherState {
            desired: selection,
            realized: selection,
            desired_manual_transition: ManualTransitionStatus::Inactive,
            realized_manual_transition: ManualTransitionStatus::Inactive,
            desired_fade_to_black: FadeToBlackState {
                target_active: false,
                position: FadeToBlackPosition::LIVE,
            },
            realized_fade_to_black: FadeToBlackState {
                target_active: false,
                position: FadeToBlackPosition::LIVE,
            },
            runtime_generation: None,
        }
    }

    #[test]
    fn tile_menu_notes_explain_each_disabled_group_once() {
        let reasons = TileReasons {
            preview: "no preview permission",
            cut: "a manual T-bar transition is in progress",
            edit: "this session lacks the edit_project permission",
        };
        let open = TileGates {
            preview: true,
            transition: true,
        };
        assert_eq!(
            tile_menu_notes(Locale::ENGLISH, open, true, None, reasons),
            Vec::<String>::new()
        );
        assert_eq!(
            tile_menu_notes(Locale::ENGLISH, open, false, Some("ignored"), reasons),
            [
                "Rename, Move, and Remove unavailable: this session lacks the edit_project permission"
            ]
        );
        assert_eq!(
            tile_menu_notes(
                Locale::ENGLISH,
                open,
                true,
                Some("this input is on Program"),
                reasons
            ),
            ["Remove unavailable: this input is on Program"]
        );
        let no_cut = TileGates {
            transition: false,
            ..open
        };
        assert_eq!(
            tile_menu_notes(Locale::ENGLISH, no_cut, true, None, reasons),
            ["Cut unavailable: a manual T-bar transition is in progress"]
        );
        // Without Preview selection, Cut is covered by the same note.
        let closed = TileGates {
            preview: false,
            transition: false,
        };
        assert_eq!(
            tile_menu_notes(Locale::ENGLISH, closed, false, None, reasons),
            [
                "Preview and Cut unavailable: no preview permission",
                "Rename, Move, and Remove unavailable: this session lacks the edit_project permission",
            ]
        );
    }

    #[test]
    fn tile_menu_notes_are_worded_in_the_console_language() {
        let spanish = Locale::new(Language::Spanish);
        let reasons = TileReasons {
            preview: Msg::ReasonNoSelectPreview.en(),
            cut: Msg::ReasonManualInFlight.en(),
            edit: Msg::ReasonProjectLocked.en(),
        };
        let closed = TileGates {
            preview: false,
            transition: false,
        };
        assert_eq!(
            tile_menu_notes(spanish, closed, false, None, reasons),
            [
                "Previo y corte no disponibles: esta sesión no tiene el permiso select_preview",
                "Renombrar, mover y quitar no disponibles: el proyecto está bloqueado contra ediciones",
            ]
        );
    }

    #[test]
    fn moves_that_would_shift_a_locked_neighbour_are_blocked() {
        let inputs = [input(1), input(2), input(3)];
        let locks = EditLocks {
            project: false,
            inputs: vec![input(2)],
        };
        let reason = Some("the neighbouring input is locked against moves");
        assert_eq!(
            neighbour_move_lock_reason(&inputs, &locks, 0, InputMoveDirection::Down),
            reason
        );
        assert_eq!(
            neighbour_move_lock_reason(&inputs, &locks, 2, InputMoveDirection::Up),
            reason
        );
        assert_eq!(
            neighbour_move_lock_reason(&inputs, &locks, 0, InputMoveDirection::Up),
            None
        );
        assert_eq!(
            neighbour_move_lock_reason(&inputs, &locks, 2, InputMoveDirection::Down),
            None
        );
        assert_eq!(
            neighbour_move_lock_reason(&inputs, &EditLocks::default(), 1, InputMoveDirection::Up),
            None
        );
    }

    #[test]
    fn tiles_borrow_only_fresh_tap_frames_of_their_own_realized_source() {
        let sim = MonitorFrameOrigin::Simulated;
        let routing = switcher(2, 1);
        let frames = [Some(frame(1, sim, 100)), Some(frame(2, sim, 100))];
        assert_eq!(
            thumbnail_tap(input(1), routing, frames),
            Some(MonitorTap::Preview)
        );
        assert_eq!(
            thumbnail_tap(input(2), routing, frames),
            Some(MonitorTap::Program)
        );
        assert_eq!(thumbnail_tap(input(3), routing, frames), None);
        // Stale frames are never borrowed.
        assert_eq!(
            thumbnail_tap(input(2), routing, [None, Some(frame(2, sim, 1_500))]),
            None
        );
        // A frame of a source the tap no longer realizes is not borrowed.
        assert_eq!(
            thumbnail_tap(input(2), switcher(3, 1), [None, Some(frame(2, sim, 100))]),
            None
        );
        // The Program frame wins when one input is on both buses.
        assert_eq!(
            thumbnail_tap(
                input(4),
                switcher(4, 4),
                [Some(frame(4, sim, 100)), Some(frame(4, sim, 100))]
            ),
            Some(MonitorTap::Program)
        );
        assert_eq!(
            thumbnail_tap(
                input(4),
                switcher(4, 4),
                [Some(frame(4, MonitorFrameOrigin::Native, 100)), None]
            ),
            Some(MonitorTap::Preview)
        );
        assert_eq!(thumbnail_tap(input(1), routing, [None, None]), None);
    }

    #[test]
    fn thumbnail_tags_name_the_tap_and_simulated_origin() {
        assert_eq!(
            thumbnail_tag(MonitorTap::Program, MonitorFrameOrigin::Simulated),
            "PGM TAP · SIM"
        );
        assert_eq!(
            thumbnail_tag(MonitorTap::Preview, MonitorFrameOrigin::Native),
            "PVW TAP"
        );
    }

    #[test]
    fn tile_columns_fit_available_width() {
        assert_eq!(dynamic_columns(100.0, 8.0), 1);
        assert_eq!(dynamic_columns(MIN_TILE_WIDTH * 2.0 + 8.0, 8.0), 2);
        assert_eq!(dynamic_columns(MIN_TILE_WIDTH * 2.0 + 7.0, 8.0), 1);
    }

    #[test]
    fn tile_grid_terminates_for_unbounded_or_nan_widths() {
        // An infinite width used to loop forever adding columns.
        assert_eq!(dynamic_columns(f32::INFINITY, 8.0), 1);
        assert_eq!(dynamic_columns(f32::NAN, 8.0), 1);
        assert_eq!(bank_grid(f32::INFINITY, 400.0, 4, 8.0).0, 1);
    }

    #[test]
    fn lifecycle_panel_reconciles_dialogs_and_reserves_ids() {
        let mut view = base_view();
        view.input_categories = vec![
            InputCategoryStatus {
                id: 1,
                name: "Cameras".into(),
            },
            InputCategoryStatus {
                id: 2,
                name: "Playback".into(),
            },
        ];
        let mut panel = LifecyclePanel::default();
        assert!(!panel.dialog_open());
        panel.open_replace(input(1), "Camera 1");
        assert_eq!(
            panel
                .replace
                .as_ref()
                .map(|draft| (draft.input, draft.kind)),
            Some((input(1), SourceKind::Solid))
        );
        panel.replace_system_audio(
            input(2),
            "Audio",
            &SystemAudioConfig::new(fm_protocol::SystemAudioBackend::Alsa, "plughw:1"),
        );
        let replace = panel.replace.as_ref().unwrap();
        assert_eq!(replace.kind, SourceKind::SystemAudio);
        assert_eq!(
            replace.system_audio.backend,
            fm_protocol::SystemAudioBackend::Alsa
        );
        assert_eq!(replace.system_audio.device, "plughw:1");
        let capture =
            ScreenCaptureConfig::new(fm_protocol::ScreenCaptureTarget::Screen { index: 2 });
        panel.replace_screen_capture(input(3), "Deck", &capture);
        let replace = panel.replace.as_ref().unwrap();
        assert_eq!(replace.kind, SourceKind::ScreenCapture);
        assert_eq!(replace.screen_capture.config, capture);
        panel.open_categories(&view);
        assert_eq!(
            panel.categories.as_ref().unwrap().rows,
            view.input_categories
        );
        assert!(panel.categories.as_ref().unwrap().new_name.is_empty());
        panel.open_import();
        assert!(panel.import.as_ref().unwrap().focus_pending);
        assert!(panel.dialog_open());

        panel.filter = BankFilter::Category(2);
        panel.reconcile(Some(&view));
        assert_eq!(panel.filter, BankFilter::Category(2));
        assert!(panel.replace.is_some());
        assert!(panel.categories.is_some());
        assert!(panel.import.is_some());
        let mut changed = view;
        changed.inputs.retain(|id| *id != input(3));
        changed.input_categories.retain(|category| category.id != 2);
        panel.reconcile(Some(&changed));
        assert_eq!(panel.filter, BankFilter::All);
        assert!(panel.replace.is_none());
        panel.reconcile(None);
        assert!(!panel.dialog_open());

        let mut fresh = LifecyclePanel::default();
        assert_eq!(
            fresh.allocate_ids(&[input(2), input(1)], 2),
            Some(vec![input(3), input(4)])
        );
        assert_eq!(fresh.reserved, Some(input(4)));
        assert_eq!(fresh.allocate_ids(&[], 2), Some(vec![input(5), input(6)]));
        assert_eq!(fresh.reserved, Some(input(6)));
        assert_eq!(fresh.allocate_ids(&[], 0), Some(Vec::new()));
        assert_eq!(fresh.reserved, Some(input(6)));
    }

    #[test]
    fn bank_grid_grows_tiles_to_fill_tall_areas_and_scrolls_when_short() {
        // A wide, tall bank: four columns of large tiles fit in two rows.
        assert_eq!(bank_grid(1180.0, 560.0, 7, 8.0), (4, 289.0));
        // Huge area: tiles stop at the maximum width.
        assert_eq!(bank_grid(1180.0, 2_000.0, 7, 8.0), (1, MAX_TILE_WIDTH));
        // The 1920x1080 bank keeps four columns.
        assert_eq!(bank_grid(760.0, 480.0, 7, 8.0), (4, 184.0));
        // Too short for any grid: the densest grid of minimum tiles scrolls.
        assert_eq!(bank_grid(330.0, 80.0, 7, 8.0), (2, 161.0));
        assert_eq!(bank_grid(100.0, 80.0, 7, 8.0), (1, MIN_TILE_WIDTH));
        // Never more columns than inputs.
        assert_eq!(bank_grid(1180.0, 100.0, 2, 8.0).0, 2);
    }
}
