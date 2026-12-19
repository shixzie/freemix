//! Pure cue-list workflow state.
//!
//! This module owns the toolkit-free cue list intents, keys, session gates,
//! typed refusals, availability, exact protocol payload mapping, validation,
//! bounded draft/pending/preview helpers and coalescing policy shared by the
//! current egui shell and the upcoming Rune shell. It never reads a window,
//! draws a widget or dispatches a command: callers reduce one replicated
//! [`ClientView`] plus the optional cue-list, script, title, clock, input and
//! stream tables through a [`CueContext`], resolve an accepted [`CueIntent`]
//! through [`CueGate`], and convert it into its exact protocol payload.
//!
//! Session gating reuses [`ControlGate`], [`ControlPermission`], [`Refusal`],
//! [`SessionPermissions`] and [`StudioConnectionStatus`] from
//! [`crate::switching`]. List edits (`Set`/`Remove`) need `edit_project` and
//! honour the project padlock; live operations need `transition`, and GO/Arm
//! additionally need every permission the fired chain can ask for:
//! `select_preview` for Preview actions, `control_audio` for `AudioGain` and
//! `AudioMute`, `edit_project` for title text/number actions, and every verb of
//! a script step's script in any branch. Chain permissions are reported in
//! the operator-fixing order Preview, audio, title.
//!
//! Every cue command is an ordered operator command or a project edit: list
//! edits are undoable steps, GO/standby/transport operations are journaled
//! controls, and the worker has no coalescing arm for `StudioIntent::Cue`.
//! Adjacent cue intents are therefore never merged; the policy lives here so
//! both renderers and the worker queue agree.

use fm_protocol::{
    CommandPayload, CueListSpec, CueListStatus, CueOperation, CueRunStatus, MAX_CUE_ACTIONS,
    MAX_CUE_ARM_MS, MAX_CUE_CLOCK_VALUE_NS, MAX_CUE_DELAY_MS, MAX_CUE_LIST_ACTIONS,
    MAX_CUE_LIST_SCRIPT_STEPS, MAX_CUE_LIST_TEXT_BYTES, MAX_CUE_LISTS, MAX_CUE_TEXT_BYTES,
    MAX_CUE_TITLE_NUMBER, MAX_CUE_TRANSITION_FRAMES, MAX_CUE_WAIT_FRAMES, MAX_CUES,
    MAX_PAGED_PAGES, PagedNavigation, ScriptStatus, TitleFieldValue, TransitionFavoriteEffect,
    WireCue, WireCueAction, WireInputId, WireInputTarget, WireStreamTargetId, WireTargetBindings,
    WireTitleFieldId, clock_name_is_valid, cue_name_is_valid,
};
use fm_types::InputId;

use crate::i18n::{Locale, Msg};
use crate::scripts::{ScriptVerb, script_verbs, script_waits};
use crate::switching::{
    ControlGate, ControlPermission, Refusal, SessionPermissions, StudioConnectionStatus,
};
use crate::{ClientView, ProjectState, StreamStatus, TitleStatus};

/// Most list specs a draft remembers while waiting for their echoes.
pub const MAX_CUE_DRAFT_HISTORY: usize = 32;

/// Optional replicated tables layered over one [`ClientView`].
///
/// The view already carries inputs, streams and the project padlock. The
/// optional tables come from [`ProjectState`] or a test fixture; when one is
/// absent its validation is skipped so a worker holding only a view can still
/// validate structural bounds and view references.
#[derive(Clone, Copy, Debug, Default)]
pub struct CueContext<'a> {
    pub view: Option<&'a ClientView>,
    pub inputs: Option<&'a [InputId]>,
    pub streams: Option<&'a [StreamStatus]>,
    pub cue_lists: Option<&'a [CueListStatus]>,
    pub scripts: Option<&'a [ScriptStatus]>,
    pub titles: Option<&'a [TitleStatus]>,
    pub production_clocks: Option<&'a [String]>,
}

impl<'a> CueContext<'a> {
    /// An empty context: only structural bounds validate.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            view: None,
            inputs: None,
            streams: None,
            cue_lists: None,
            scripts: None,
            titles: None,
            production_clocks: None,
        }
    }

    /// A context carrying only a synchronized view.
    #[must_use]
    pub fn from_view(view: &'a ClientView) -> Self {
        Self {
            view: Some(view),
            inputs: Some(view.inputs.as_slice()),
            streams: Some(view.streams.as_slice()),
            cue_lists: None,
            scripts: None,
            titles: None,
            production_clocks: None,
        }
    }

    /// A context carrying the view and every replicated table cue
    /// validation reads from `state`.
    #[must_use]
    pub fn from_project(view: Option<&'a ClientView>, state: &'a ProjectState) -> Self {
        Self {
            view,
            inputs: Some(view.map_or_else(|| state.inputs(), |view| view.inputs.as_slice())),
            streams: Some(view.map_or_else(|| state.streams(), |view| view.streams.as_slice())),
            cue_lists: Some(state.cue_lists()),
            scripts: Some(state.scripts()),
            titles: Some(state.titles()),
            production_clocks: Some(state.production_clocks()),
        }
    }

    /// Attaches the synchronized view and its input and stream rosters.
    #[must_use]
    pub fn with_view(mut self, view: &'a ClientView) -> Self {
        self.view = Some(view);
        self.inputs = Some(view.inputs.as_slice());
        self.streams = Some(view.streams.as_slice());
        self
    }

    /// Attaches the replicated input roster.
    #[must_use]
    pub const fn with_inputs(mut self, inputs: &'a [InputId]) -> Self {
        self.inputs = Some(inputs);
        self
    }

    /// Attaches the replicated stream roster.
    #[must_use]
    pub const fn with_streams(mut self, streams: &'a [StreamStatus]) -> Self {
        self.streams = Some(streams);
        self
    }

    /// Attaches the replicated cue lists.
    #[must_use]
    pub const fn with_cue_lists(mut self, cue_lists: &'a [CueListStatus]) -> Self {
        self.cue_lists = Some(cue_lists);
        self
    }

    /// Attaches the replicated scripts.
    #[must_use]
    pub const fn with_scripts(mut self, scripts: &'a [ScriptStatus]) -> Self {
        self.scripts = Some(scripts);
        self
    }

    /// Attaches the replicated titles.
    #[must_use]
    pub const fn with_titles(mut self, titles: &'a [TitleStatus]) -> Self {
        self.titles = Some(titles);
        self
    }

    /// Attaches the project's production clock names.
    #[must_use]
    pub fn with_production_clocks(mut self, clocks: &'a [String]) -> Self {
        self.production_clocks = Some(clocks);
        self
    }

    fn input_roster(self) -> Option<&'a [InputId]> {
        self.inputs
            .or_else(|| self.view.map(|view| view.inputs.as_slice()))
    }

    fn stream_roster(self) -> Option<&'a [StreamStatus]> {
        self.streams
            .or_else(|| self.view.map(|view| view.streams.as_slice()))
    }
}

/// Session gates for cue-list controls.
///
/// Every cue control needs a ready connection, a synchronized view and a
/// session grant; cue commands do not depend on manual or timed transition
/// in-flight state, so those switching gates are not represented here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CueGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub permissions: SessionPermissions,
}

impl CueGate {
    /// Builds the gate from the connection status, synchronized-view flag
    /// and session permissions.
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
        }
    }

    /// Builds the gate from the shared switching control gate, discarding
    /// transition in-flight state that cue commands do not depend on.
    #[must_use]
    pub const fn from_control(gate: ControlGate) -> Self {
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            permissions: gate.permissions,
        }
    }

    /// The shared switching gate this adapter represents; cue controls ignore
    /// manual and timed transition in-flight state.
    #[must_use]
    pub const fn control_gate(self) -> ControlGate {
        ControlGate {
            connection: self.connection_status,
            has_view: self.has_view,
            permissions: self.permissions,
            manual_transition_in_flight: false,
            transition_in_flight: false,
        }
    }

    /// The first connection or synchronized-view gate, in the order an
    /// operator fixes them.
    #[must_use]
    pub const fn base_refusal(self) -> Option<Refusal> {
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
        if let Some(refusal) = self.base_refusal() {
            return Some(refusal);
        }
        if self.permissions.allows(permission) {
            None
        } else {
            Some(Refusal::PermissionDenied(permission))
        }
    }

    /// The first session gate that refuses `intent`'s own permission.
    #[must_use]
    pub fn intent_refusal(self, intent: &CueIntent) -> Option<Refusal> {
        self.permission_refusal(intent.permission())
    }

    /// The cue workflow controls currently available.
    #[must_use]
    pub const fn availability(self) -> CueAvailability {
        CueAvailability {
            control: self
                .permission_refusal(ControlPermission::Transition)
                .is_none(),
            edit: self
                .permission_refusal(ControlPermission::EditProject)
                .is_none(),
        }
    }

    /// Checks only the session portion of a live control, in operator order.
    fn control_session(self, context: CueContext<'_>) -> Result<(), CueRefusal> {
        if let Some(refusal) = self.permission_refusal(ControlPermission::Transition) {
            return Err(CueRefusal::Session(refusal));
        }
        context
            .view
            .ok_or(CueRefusal::Session(Refusal::NotSynchronized))?;
        Ok(())
    }

    /// Resolves one cue intent against session gates, project padlock, the
    /// replicated view and the context's cue-list, script, title, clock and
    /// roster tables.
    ///
    /// The refusal order is deterministic: session connection/view/permission
    /// gates first, the project padlock for edits, then the addressed list or
    /// cue's state, chain permissions for GO/Arm, and finally structural and
    /// reference validation.
    ///
    /// # Errors
    ///
    /// Returns the session, padlock, state, chain-permission, stale-reference
    /// or structural refusal that blocks the intent.
    pub fn resolve(
        self,
        context: CueContext<'_>,
        intent: CueIntent,
    ) -> Result<CueIntent, CueRefusal> {
        if let Some(refusal) = self.intent_refusal(&intent) {
            return Err(CueRefusal::Session(refusal));
        }
        let view = context
            .view
            .ok_or(CueRefusal::Session(Refusal::NotSynchronized))?;
        if intent.is_edit() && view.edit_locks.project {
            return Err(CueRefusal::ProjectLocked);
        }
        if let CueIntent::Control { list, operation } = &intent {
            self.check_control_permissions(context, *list, *operation)?;
        }
        validate_command(context, &intent)?;
        Ok(intent)
    }

    /// The intent `key` sends for `list` with the panel keys' gates: every
    /// key needs the transition gate; GO and arming need a cue on standby and
    /// the chain's permissions; arming needs a valid delay; Disarm needs an
    /// armed GO.
    ///
    /// # Errors
    ///
    /// Returns the session, standby, armed, arm-delay, unknown-cue,
    /// chain-permission or reference refusal that blocks the key.
    pub fn key_intent(
        self,
        context: CueContext<'_>,
        list: &CueListStatus,
        typed_delay: &str,
        key: CueKey,
    ) -> Result<CueIntent, CueRefusal> {
        self.control_session(context)?;
        let operation = key.operation(list, typed_delay)?;
        self.resolve(
            context,
            CueIntent::Control {
                list: list.id,
                operation,
            },
        )
    }

    /// The intent `key` sends for one cue of `list`, firing or arming that
    /// cue directly instead of the list's standby cue. Only Go, Arm and `ArmIn`
    /// apply to one cue.
    ///
    /// # Errors
    ///
    /// Returns the same refusals as [`Self::key_intent`], plus
    /// [`CueRefusal::KeyNotForCue`] for a key that acts only on the list.
    pub fn cue_key_intent(
        self,
        context: CueContext<'_>,
        list: &CueListStatus,
        cue: u64,
        typed_delay: &str,
        key: CueKey,
    ) -> Result<CueIntent, CueRefusal> {
        self.control_session(context)?;
        let operation = key.cue_operation(list, cue, typed_delay)?;
        self.resolve(
            context,
            CueIntent::Control {
                list: list.id,
                operation,
            },
        )
    }

    fn check_control_permissions(
        self,
        context: CueContext<'_>,
        list: u64,
        operation: CueOperation,
    ) -> Result<(), CueRefusal> {
        if list == 0 {
            return Err(CueRefusal::InvalidListId);
        }
        let (cue, targets, in_ms) = match operation {
            CueOperation::Go { cue, targets } => (cue, targets, None),
            CueOperation::Arm {
                cue,
                in_ms,
                targets,
            } => (cue, targets, Some(in_ms)),
            CueOperation::Standby { .. }
            | CueOperation::Back
            | CueOperation::Skip
            | CueOperation::Stop
            | CueOperation::Reset
            | CueOperation::Disarm => return Ok(()),
        };
        let Some(cue_lists) = context.cue_lists else {
            return Ok(());
        };
        let list_status = cue_lists
            .iter()
            .find(|candidate| candidate.id == list)
            .ok_or(CueRefusal::UnknownList(list))?;
        let target = target_cue(list_status, cue)?;
        let scripts = context.scripts.unwrap_or(&[]);
        let permissions = chain_permissions(list_status, scripts, target);
        if let Some(missing) = permissions.first_missing(self.permissions) {
            return Err(match missing {
                ControlPermission::SelectPreview => CueRefusal::ChainPreview,
                ControlPermission::ControlAudio => CueRefusal::ChainAudio,
                ControlPermission::Transition | ControlPermission::EditProject => {
                    CueRefusal::ChainTitle
                }
            });
        }
        if let Some(in_ms) = in_ms {
            validate_arm_delay(in_ms)?;
        }
        validate_bindings(context, targets)?;
        Ok(())
    }
}

/// Session-level cue workflow availability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CueAvailability {
    /// Connection, view and `transition` permission are available.
    pub control: bool,
    /// Connection, view and `edit_project` permission are available.
    pub edit: bool,
}

/// Why a cue workflow control, intent or payload is unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CueRefusal {
    /// Connection, synchronization or permission gate from the shared
    /// switching gate.
    Session(Refusal),
    /// Project-wide edits are refused while the project padlock is engaged.
    ProjectLocked,
    /// Cue list identifier zero is reserved for waiting script runs.
    InvalidListId,
    /// The addressed list is not in the replicated cue lists.
    UnknownList(u64),
    /// The addressed cue is not in the replicated list.
    UnknownCue { list: u64, cue: u64 },
    /// No cue of the list is on standby.
    NoStandby { list: u64 },
    /// A cue of the list is waiting on its next actions.
    Running { list: u64, cue: u64 },
    /// The list's armed GO names `cue`.
    Armed { list: u64, cue: u64 },
    /// No GO of the list is armed.
    NotArmed { list: u64 },
    /// The show already holds the maximum number of cue lists.
    ListsFull,
    /// The armed GO delay is missing, malformed or out of range.
    InvalidArmDelay,
    /// The cue list definition fails structural validation.
    InvalidSpec(CueSpecError),
    /// A fixed input target is not in the replicated input roster.
    UnknownInput(InputId),
    /// A title action names an input that is not a replicated title.
    UnknownTitle(InputId),
    /// A title field action names a field the replicated title lacks.
    UnknownTitleField {
        input: InputId,
        field: WireTitleFieldId,
    },
    /// A title number action names a field that is not a number or text
    /// field.
    InvalidTitleNumberField {
        input: InputId,
        field: WireTitleFieldId,
    },
    /// A script step names a script outside the replicated scripts.
    UnknownScript(u64),
    /// A script step names a script that waits, which a cue step cannot run.
    ScriptWaits(u64),
    /// A stream action names a target outside the replicated stream roster.
    UnknownStreamTarget(WireStreamTargetId),
    /// A clock action names a production clock the replicated show lacks.
    UnknownClock,
    /// The fired chain selects Preview and the session lacks
    /// `select_preview`.
    ChainPreview,
    /// The fired chain changes audio and the session lacks `control_audio`.
    ChainAudio,
    /// The fired chain edits title text or numbers and the session lacks
    /// `edit_project`.
    ChainTitle,
    /// A one-cue key was used with a key that only acts on the whole list.
    KeyNotForCue,
}

/// Why a cue list definition fails structural validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CueSpecError {
    /// A list name or cue name is blank, too long or contains a control
    /// character; `cue` is `None` for the list name.
    InvalidName { cue: Option<u64> },
    /// The list holds more than [`MAX_CUES`] cues.
    TooManyCues { count: usize },
    /// Two cues share an identifier.
    DuplicateCue(u64),
    /// One cue holds more than [`MAX_CUE_ACTIONS`] actions.
    TooManyActions { cue: u64, count: usize },
    /// The list holds more than [`MAX_CUE_LIST_ACTIONS`] actions in all.
    TooManyListActions { count: usize },
    /// The list holds more than [`MAX_CUE_LIST_SCRIPT_STEPS`] script steps.
    TooManyScriptSteps { count: usize },
    /// The list's title text exceeds [`MAX_CUE_LIST_TEXT_BYTES`].
    TooMuchText { bytes: usize },
    /// One action is outside its wire bounds.
    InvalidAction { cue: u64, action: usize },
    /// A cue list action reads the firing control's value, which only a
    /// fired shortcut carries.
    FiredValue { cue: u64, action: usize },
    /// One cue takes Program twice on the same frame.
    ConflictingTakes { cue: u64 },
    /// A cue auto-follows into a cue that takes Program again on the same
    /// frame.
    ConflictingFollowTakes { leader: u64, follower: u64 },
}

impl CueSpecError {
    /// The typed message key for this specification error.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::TooManyCues { .. } => Msg::CueReasonCuesFull,
            Self::TooManyActions { .. } => Msg::CueReasonActionsFull,
            Self::TooManyScriptSteps { .. } => Msg::CueReasonNoScriptsLeft,
            Self::FiredValue { .. } => Msg::CueReasonFiredOnlyInShortcuts,
            Self::InvalidName { .. }
            | Self::DuplicateCue(_)
            | Self::TooManyListActions { .. }
            | Self::TooMuchText { .. }
            | Self::InvalidAction { .. }
            | Self::ConflictingTakes { .. }
            | Self::ConflictingFollowTakes { .. } => Msg::ReasonStateDisallows,
        }
    }
}

impl CueRefusal {
    /// The typed message key for this refusal.
    #[must_use]
    #[allow(clippy::too_many_lines)] // one message key per refusal variant
    pub const fn message(self) -> Msg {
        match self {
            Self::Session(refusal) => refusal.message(),
            Self::ProjectLocked => Msg::ReasonProjectLocked,
            Self::InvalidListId
            | Self::UnknownList(_)
            | Self::UnknownCue { .. }
            | Self::InvalidTitleNumberField { .. }
            | Self::UnknownScript(_)
            | Self::UnknownStreamTarget(_)
            | Self::UnknownClock
            | Self::KeyNotForCue => Msg::ReasonStateDisallows,
            Self::NoStandby { .. } => Msg::CueReasonNoStandby,
            Self::Running { .. } => Msg::CueReasonRunning,
            Self::Armed { .. } => Msg::CueReasonArmed,
            Self::NotArmed { .. } => Msg::CueReasonNotArmed,
            Self::ListsFull => Msg::CueReasonListsFull,
            Self::InvalidArmDelay => Msg::CueReasonArmDelay,
            Self::InvalidSpec(error) => error.message(),
            Self::UnknownInput(_) => Msg::ReasonUnknownInput,
            Self::UnknownTitle(_) => Msg::TitleRejUnknownTitle,
            Self::UnknownTitleField { .. } => Msg::TitleRejUnknownField,
            Self::ScriptWaits(_) => Msg::CuePvRefScriptWaits,
            Self::ChainPreview => Msg::CueReasonChainPreview,
            Self::ChainAudio => Msg::CueReasonChainAudio,
            Self::ChainTitle => Msg::CueReasonChainTitle,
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

impl From<Refusal> for CueRefusal {
    fn from(refusal: Refusal) -> Self {
        Self::Session(refusal)
    }
}

impl core::fmt::Display for CueRefusal {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str((*self).english())
    }
}

impl std::error::Error for CueRefusal {}

/// A toolkit-free cue list operator intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CueIntent {
    /// Creates or replaces one list (`cue_list_set`): an undoable project
    /// edit.
    Set { list: u64, spec: CueListSpec },
    /// Deletes one list (`cue_list_remove`): an undoable project edit.
    Remove { list: u64 },
    /// A live cue list operation (`cue_go`, `cue_standby`, ..., `cue_arm`,
    /// `cue_disarm`): a journaled operator control.
    Control { list: u64, operation: CueOperation },
}

impl CueIntent {
    /// The cue list this intent addresses.
    #[must_use]
    pub const fn list(&self) -> u64 {
        match self {
            Self::Set { list, .. } | Self::Remove { list } | Self::Control { list, .. } => *list,
        }
    }

    /// The session permission this intent needs beyond a GO/Arm chain's
    /// action permissions.
    #[must_use]
    pub const fn permission(&self) -> ControlPermission {
        match self {
            Self::Set { .. } | Self::Remove { .. } => ControlPermission::EditProject,
            Self::Control { .. } => ControlPermission::Transition,
        }
    }

    /// Whether this intent is a project edit honoured by the project padlock.
    #[must_use]
    pub const fn is_edit(&self) -> bool {
        matches!(self, Self::Set { .. } | Self::Remove { .. })
    }

    /// Whether this intent is an ordered command that must never be
    /// coalesced away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(&self) -> bool {
        true
    }

    /// Whether this intent is a replaceable latest-wins value (never: every
    /// cue edit and control is observable in command order).
    #[must_use]
    pub const fn is_replaceable(&self) -> bool {
        false
    }

    /// The exact protocol payload for this intent, validating structural
    /// bounds, list/cue state and every reference the context carries.
    ///
    /// # Errors
    ///
    /// Returns the list state, unknown cue/list, structural, reference or
    /// arm-delay refusal that blocks payload resolution.
    pub fn command_payload(self, context: CueContext<'_>) -> Result<CommandPayload, CueRefusal> {
        validate_command(context, &self)?;
        Ok(match self {
            Self::Set { list, spec } => CommandPayload::SetCueList {
                list,
                spec: Box::new(spec),
                position: None,
            },
            Self::Remove { list } => CommandPayload::RemoveCueList { list },
            Self::Control { list, operation } => CommandPayload::CueControl { list, operation },
        })
    }
}

/// A cue control key or external binding action. Each acts on the list's
/// standby cue except Go/Arm/ArmIn on a named cue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CueKey {
    /// Fires the cue on standby.
    Go,
    /// Moves standby to the previous cue (`cue_back`).
    Previous,
    /// Moves standby past its cue without firing it (`cue_skip`).
    Next,
    /// Drops a waiting cue's remaining actions and the armed GO.
    Stop,
    /// Clears the run state and puts the first cue on standby.
    Reset,
    /// Arms a GO of the standby cue after the panel's delay text.
    Arm,
    /// Arms a GO of the standby cue after this many milliseconds.
    ArmIn(u32),
    /// Drops the armed GO.
    Disarm,
}

impl CueKey {
    /// The operation this list-level key sends for `list`.
    ///
    /// # Errors
    ///
    /// Returns the standby, armed or arm-delay refusal that blocks the key.
    pub fn operation(
        self,
        list: &CueListStatus,
        typed_delay: &str,
    ) -> Result<CueOperation, CueRefusal> {
        Ok(match self {
            Self::Go => {
                standby_cue(list)?;
                CueOperation::Go {
                    cue: None,
                    targets: WireTargetBindings::default(),
                }
            }
            Self::Previous => CueOperation::Back,
            Self::Next => CueOperation::Skip,
            Self::Stop => CueOperation::Stop,
            Self::Reset => CueOperation::Reset,
            Self::Arm => {
                standby_cue(list)?;
                let in_ms = parse_arm_delay(typed_delay).ok_or(CueRefusal::InvalidArmDelay)?;
                CueOperation::Arm {
                    cue: None,
                    in_ms,
                    targets: WireTargetBindings::default(),
                }
            }
            Self::ArmIn(in_ms) => {
                standby_cue(list)?;
                validate_arm_delay(in_ms)?;
                CueOperation::Arm {
                    cue: None,
                    in_ms,
                    targets: WireTargetBindings::default(),
                }
            }
            Self::Disarm => {
                if list.state.armed.is_none() {
                    return Err(CueRefusal::NotArmed { list: list.id });
                }
                CueOperation::Disarm
            }
        })
    }

    /// The operation this key sends for one named cue `cue` of `list`. Only
    /// Go, Arm and `ArmIn` apply to one cue.
    ///
    /// # Errors
    ///
    /// Returns [`CueRefusal::KeyNotForCue`], [`CueRefusal::UnknownCue`] or
    /// [`CueRefusal::InvalidArmDelay`] when it blocks the key.
    pub fn cue_operation(
        self,
        list: &CueListStatus,
        cue: u64,
        typed_delay: &str,
    ) -> Result<CueOperation, CueRefusal> {
        require_cue(list, cue)?;
        Ok(match self {
            Self::Go => CueOperation::Go {
                cue: Some(cue),
                targets: WireTargetBindings::default(),
            },
            Self::Arm => CueOperation::Arm {
                cue: Some(cue),
                in_ms: parse_arm_delay(typed_delay).ok_or(CueRefusal::InvalidArmDelay)?,
                targets: WireTargetBindings::default(),
            },
            Self::ArmIn(in_ms) => {
                validate_arm_delay(in_ms)?;
                CueOperation::Arm {
                    cue: Some(cue),
                    in_ms,
                    targets: WireTargetBindings::default(),
                }
            }
            Self::Previous | Self::Next | Self::Stop | Self::Reset | Self::Disarm => {
                return Err(CueRefusal::KeyNotForCue);
            }
        })
    }
}

/// Whether `in_ms` is a valid armed GO delay.
fn validate_arm_delay(in_ms: u32) -> Result<(), CueRefusal> {
    if (1..=MAX_CUE_ARM_MS).contains(&in_ms) {
        Ok(())
    } else {
        Err(CueRefusal::InvalidArmDelay)
    }
}

/// The milliseconds an operator's arm delay names: whole seconds as `SS`,
/// `MM:SS`, or `HH:MM:SS` (minutes and seconds below 60 after the first
/// part), from one second to [`MAX_CUE_ARM_MS`]. `None` otherwise.
#[must_use]
pub fn parse_arm_delay(text: &str) -> Option<u32> {
    let parts = text
        .trim()
        .split(':')
        .map(|part| {
            (!part.is_empty() && part.len() <= 6 && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse::<u64>().ok())
                .flatten()
        })
        .collect::<Option<Vec<_>>>()?;
    let seconds = match parts[..] {
        [seconds] => seconds,
        [minutes, seconds] if seconds < 60 => minutes * 60 + seconds,
        [hours, minutes, seconds] if minutes < 60 && seconds < 60 => {
            hours * 3_600 + minutes * 60 + seconds
        }
        _ => return None,
    };
    let millis = u32::try_from(seconds.checked_mul(1_000)?).ok()?;
    (1_000..=MAX_CUE_ARM_MS).contains(&millis).then_some(millis)
}

/// One cue's run role, for a status chip.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CueRole {
    Idle,
    Live,
    Standby,
    Waiting,
    /// A GO of the cue is armed.
    Armed,
    Played,
    Fault,
}

impl CueRole {
    /// The role of `cue` under `state`: a fault or wait outranks live, which
    /// outranks an armed GO, which outranks standby and played.
    #[must_use]
    pub fn of(state: &CueRunStatus, cue: u64) -> Self {
        if state.fault.as_ref().is_some_and(|fault| fault.cue == cue) {
            Self::Fault
        } else if state.pending.is_some_and(|pending| pending.cue == cue) {
            Self::Waiting
        } else if state.live == Some(cue) {
            Self::Live
        } else if state.armed.is_some_and(|armed| armed.cue == cue) {
            Self::Armed
        } else if state.standby == Some(cue) {
            Self::Standby
        } else if state.played.contains(&cue) {
            Self::Played
        } else {
            Self::Idle
        }
    }
}

/// The extra session permissions a cue chain needs beyond `transition`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent capability flags
pub struct CueChainPermissions {
    pub select_preview: bool,
    pub control_audio: bool,
    pub edit_project: bool,
}

impl CueChainPermissions {
    /// No extra permission is needed.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            select_preview: false,
            control_audio: false,
            edit_project: false,
        }
    }

    /// The first required permission the session lacks, in the order
    /// Preview, audio, title.
    #[must_use]
    pub const fn first_missing(self, permissions: SessionPermissions) -> Option<ControlPermission> {
        if self.select_preview && !permissions.allows(ControlPermission::SelectPreview) {
            Some(ControlPermission::SelectPreview)
        } else if self.control_audio && !permissions.allows(ControlPermission::ControlAudio) {
            Some(ControlPermission::ControlAudio)
        } else if self.edit_project && !permissions.allows(ControlPermission::EditProject) {
            Some(ControlPermission::EditProject)
        } else {
            None
        }
    }
}

pub(crate) const fn action_permission(action: &WireCueAction) -> Option<ControlPermission> {
    match action {
        WireCueAction::Preview { .. } => Some(ControlPermission::SelectPreview),
        WireCueAction::AudioGain { .. } | WireCueAction::AudioMute { .. } => {
            Some(ControlPermission::ControlAudio)
        }
        WireCueAction::TitleText { .. } | WireCueAction::TitleNumber { .. } => {
            Some(ControlPermission::EditProject)
        }
        _ => None,
    }
}

pub(crate) const fn script_verb_permission(verb: ScriptVerb) -> Option<ControlPermission> {
    match verb {
        ScriptVerb::Preview => Some(ControlPermission::SelectPreview),
        ScriptVerb::Gain | ScriptVerb::Mute | ScriptVerb::Unmute => {
            Some(ControlPermission::ControlAudio)
        }
        ScriptVerb::TitleText | ScriptVerb::TitleNumber | ScriptVerb::TitleAdd => {
            Some(ControlPermission::EditProject)
        }
        _ => None,
    }
}

fn add_action_permissions(
    permissions: &mut CueChainPermissions,
    action: &WireCueAction,
    scripts: &[ScriptStatus],
) {
    if let WireCueAction::RunScript { script } = action {
        if let Some(found) = scripts.iter().find(|candidate| candidate.id == *script)
            && !found.source_hidden
        {
            for verb in script_verbs(&found.spec.source) {
                match script_verb_permission(verb) {
                    Some(ControlPermission::SelectPreview) => permissions.select_preview = true,
                    Some(ControlPermission::ControlAudio) => permissions.control_audio = true,
                    Some(ControlPermission::EditProject) => permissions.edit_project = true,
                    Some(ControlPermission::Transition) | None => {}
                }
            }
        }
        return;
    }
    match action_permission(action) {
        Some(ControlPermission::SelectPreview) => permissions.select_preview = true,
        Some(ControlPermission::ControlAudio) => permissions.control_audio = true,
        Some(ControlPermission::EditProject) => permissions.edit_project = true,
        Some(ControlPermission::Transition) | None => {}
    }
}

fn cue_chain(list: &CueListStatus, cue: u64) -> Option<Vec<&WireCue>> {
    let start = list.spec.cues.iter().position(|found| found.id == cue)?;
    let mut chain = Vec::new();
    for found in &list.spec.cues[start..] {
        if chain.len() >= MAX_CUES {
            break;
        }
        chain.push(found);
        if !found.auto_follow {
            break;
        }
    }
    Some(chain)
}

fn permissions_for_chain(chain: &[&WireCue], scripts: &[ScriptStatus]) -> CueChainPermissions {
    let mut permissions = CueChainPermissions::none();
    for cue in chain {
        for action in &cue.actions {
            add_action_permissions(&mut permissions, action, scripts);
        }
    }
    permissions
}

fn chain_permissions(
    list: &CueListStatus,
    scripts: &[ScriptStatus],
    cue: u64,
) -> CueChainPermissions {
    cue_chain(list, cue)
        .map(|chain| permissions_for_chain(&chain, scripts))
        .unwrap_or_default()
}

/// The extra permissions firing `cue` of `list` needs, including every cue it
/// auto-follows into. `None` when the list has no cue `cue`.
#[must_use]
pub fn cue_chain_permissions(
    list: &CueListStatus,
    scripts: &[ScriptStatus],
    cue: u64,
) -> Option<CueChainPermissions> {
    let chain = cue_chain(list, cue)?;
    Some(permissions_for_chain(&chain, scripts))
}

/// Why cue controls (GO and the transport keys) are unavailable for the
/// session, if they are.
#[must_use]
pub fn control_block(gate: CueGate) -> Option<&'static str> {
    gate.permission_refusal(ControlPermission::Transition)
        .map(|refusal| CueRefusal::Session(refusal).english())
}

/// Why lists cannot be created or deleted, if they cannot: the session
/// gates, then the project padlock.
#[must_use]
pub fn edit_block(gate: CueGate, project_locked: bool) -> Option<&'static str> {
    if let Some(refusal) = gate.permission_refusal(ControlPermission::EditProject) {
        return Some(CueRefusal::Session(refusal).english());
    }
    project_locked.then_some(CueRefusal::ProjectLocked.english())
}

/// Why `list` cannot be edited, if it cannot: [`edit_block`], then a cue
/// waiting on its next actions.
#[must_use]
pub fn list_edit_block(
    gate: CueGate,
    project_locked: bool,
    list: &CueListStatus,
) -> Option<&'static str> {
    edit_block(gate, project_locked).or_else(|| {
        list.state.pending.map(|pending| {
            CueRefusal::english(CueRefusal::Running {
                list: list.id,
                cue: pending.cue,
            })
        })
    })
}

/// Why this session may not fire cue `cue` of `list`, if it may not. A GO
/// runs the cue and every cue it auto-follows into, and the authority
/// checks that whole chain up front: each action needs the permission its
/// equivalent direct command needs, and a script step (of `scripts`) the
/// permission of every action its script holds, in any branch.
#[must_use]
pub fn chain_block(
    permissions: SessionPermissions,
    scripts: &[ScriptStatus],
    list: &CueListStatus,
    cue: u64,
) -> Option<&'static str> {
    let missing = cue_chain_permissions(list, scripts, cue)?.first_missing(permissions)?;
    Some(match missing {
        ControlPermission::SelectPreview => CueRefusal::ChainPreview.english(),
        ControlPermission::ControlAudio => CueRefusal::ChainAudio.english(),
        ControlPermission::EditProject | ControlPermission::Transition => {
            CueRefusal::ChainTitle.english()
        }
    })
}

/// The GO key's intent for `list`.
///
/// # Errors
///
/// Returns the session `block`, or why nothing can fire (no cue on
/// standby).
pub fn go_intent(
    list: &CueListStatus,
    block: Option<&'static str>,
) -> Result<CueIntent, &'static str> {
    if let Some(reason) = block {
        return Err(reason);
    }
    let operation = CueKey::Go
        .operation(list, "")
        .map_err(CueRefusal::english)?;
    Ok(CueIntent::Control {
        list: list.id,
        operation,
    })
}

/// The list the `G` key fires, if it may fire `list`: like the GO key, it
/// needs a cue on standby and the permissions of the chain that cue runs
/// ([`chain_block`]), including every verb of a script step's script.
#[must_use]
pub fn go_key_list(
    permissions: SessionPermissions,
    scripts: &[ScriptStatus],
    list: &CueListStatus,
) -> Option<u64> {
    let standby = list.state.standby?;
    chain_block(permissions, scripts, list, standby)
        .is_none()
        .then_some(list.id)
}

/// Why cue `cue` of `list` cannot be deleted from the list, if it cannot:
/// the list edit block, then a GO armed for it (the engine refuses to
/// remove an armed cue).
#[must_use]
pub fn cue_remove_block(
    list: &CueListStatus,
    cue: u64,
    edit: Option<&'static str>,
) -> Option<&'static str> {
    edit.or_else(|| {
        list.state
            .armed
            .filter(|armed| armed.cue == cue)
            .map(|_| CueRefusal::english(CueRefusal::Armed { list: list.id, cue }))
    })
}

/// A bounded, toolkit-free preview of what firing `cue` of `list` reaches:
/// the cue chain across auto-follows, action count, whether it waits, and the
/// extra permissions needed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CuePreview {
    pub cue: u64,
    pub cues: Vec<u64>,
    pub actions: usize,
    pub waits: bool,
    pub permissions: CueChainPermissions,
}

/// Builds the preview of firing `cue` of `list`, or `None` when the list has
/// no such cue. The chain is bounded to [`MAX_CUES`] cues.
#[must_use]
pub fn preview_cue(list: &CueListStatus, scripts: &[ScriptStatus], cue: u64) -> Option<CuePreview> {
    let chain = cue_chain(list, cue)?;
    let cues = chain.iter().map(|found| found.id).collect();
    let actions = chain.iter().map(|found| found.actions.len()).sum();
    let waits = chain.iter().flat_map(|found| &found.actions).any(|action| {
        matches!(
            action,
            WireCueAction::Wait { .. } | WireCueAction::Delay { .. }
        )
    });
    let permissions = permissions_for_chain(&chain, scripts);
    Some(CuePreview {
        cue,
        cues,
        actions,
        waits,
        permissions,
    })
}

/// Every cue that would take Program a second time on one frame, with the
/// cue whose take it collides with: `(offending cue, earlier taker)`, the
/// two equal when one cue takes twice between waits.
#[must_use]
pub fn take_conflicts(cues: &[WireCue]) -> Vec<(u64, u64)> {
    let mut conflicts = Vec::new();
    let mut carried = None;
    for cue in cues {
        let mut taker = carried;
        let mut conflict = None;
        for action in &cue.actions {
            match action {
                WireCueAction::Wait { .. } | WireCueAction::Delay { .. } => taker = None,
                WireCueAction::Take { .. } | WireCueAction::PlaylistStart => match taker {
                    Some(earlier) => {
                        conflict.get_or_insert(earlier);
                    }
                    None => taker = Some(cue.id),
                },
                _ => {}
            }
        }
        if let Some(earlier) = conflict {
            conflicts.push((cue.id, earlier));
        }
        carried = if cue.auto_follow { taker } else { None };
    }
    conflicts
}

fn cue_action_is_valid(action: &WireCueAction) -> bool {
    let transition = |frames: u32| (1..=MAX_CUE_TRANSITION_FRAMES).contains(&frames);
    match action {
        WireCueAction::Take {
            effect,
            duration_frames,
            ..
        } => match effect {
            TransitionFavoriteEffect::Cut => *duration_frames == 0,
            _ => transition(*duration_frames),
        },
        WireCueAction::TitleText { text, .. } => {
            text.len() <= MAX_CUE_TEXT_BYTES && !text.chars().any(char::is_control)
        }
        WireCueAction::TitleNumber { add, value, .. } => {
            (!*add || *value != 0) && value.unsigned_abs() <= MAX_CUE_TITLE_NUMBER.unsigned_abs()
        }
        WireCueAction::FadeToBlack {
            duration_frames, ..
        } => transition(*duration_frames),
        WireCueAction::AudioGain { gain, .. } => gain.is_valid(),
        WireCueAction::Wait { frames } => (1..=MAX_CUE_WAIT_FRAMES).contains(frames),
        WireCueAction::Delay { millis } => (1..=MAX_CUE_DELAY_MS).contains(millis),
        WireCueAction::RunScript { script } => *script != 0,
        WireCueAction::Clock { name, operation } => {
            clock_name_is_valid(name)
                && operation.value_ns().is_none_or(|value| {
                    (-MAX_CUE_CLOCK_VALUE_NS..=MAX_CUE_CLOCK_VALUE_NS).contains(&value)
                })
        }
        WireCueAction::Page { navigation, .. } => {
            !matches!(navigation, PagedNavigation::Goto(page) if *page >= MAX_PAGED_PAGES)
        }
        WireCueAction::Preview { .. }
        | WireCueAction::OverlayOn { .. }
        | WireCueAction::OverlayOff { .. }
        | WireCueAction::TitleOn { .. }
        | WireCueAction::TitleHidden { .. }
        | WireCueAction::TitleOff { .. }
        | WireCueAction::PlaylistStart
        | WireCueAction::PlaylistStop
        | WireCueAction::AudioMute { .. }
        | WireCueAction::Record { .. }
        | WireCueAction::Stream { .. }
        | WireCueAction::Media { .. } => true,
    }
}

/// Validates a cue list definition against the protocol's structural bounds:
/// name, cue count, duplicate cue ids, cue names, per-cue and per-list action
/// counts, action ranges, title text byte budget, script-step count, fired
/// control values and one Program take per frame.
///
/// # Errors
///
/// Returns the first [`CueSpecError`] the definition breaks.
pub fn validate_cue_spec(spec: &CueListSpec) -> Result<(), CueSpecError> {
    if !cue_name_is_valid(&spec.name) {
        return Err(CueSpecError::InvalidName { cue: None });
    }
    if spec.cues.len() > MAX_CUES {
        return Err(CueSpecError::TooManyCues {
            count: spec.cues.len(),
        });
    }
    let mut actions = 0_usize;
    let mut text = 0_usize;
    let mut scripts = 0_usize;
    let mut carried: Option<u64> = None;
    for (index, cue) in spec.cues.iter().enumerate() {
        if spec.cues[..index].iter().any(|other| other.id == cue.id) {
            return Err(CueSpecError::DuplicateCue(cue.id));
        }
        if !cue_name_is_valid(&cue.name) {
            return Err(CueSpecError::InvalidName { cue: Some(cue.id) });
        }
        if cue.actions.len() > MAX_CUE_ACTIONS {
            return Err(CueSpecError::TooManyActions {
                cue: cue.id,
                count: cue.actions.len(),
            });
        }
        actions = actions.saturating_add(cue.actions.len());
        let mut taker = carried;
        for (position, action) in cue.actions.iter().enumerate() {
            if !cue_action_is_valid(action) {
                return Err(CueSpecError::InvalidAction {
                    cue: cue.id,
                    action: position,
                });
            }
            if matches!(action, WireCueAction::AudioGain { gain, .. } if gain.is_fired()) {
                return Err(CueSpecError::FiredValue {
                    cue: cue.id,
                    action: position,
                });
            }
            if let WireCueAction::TitleText { text: value, .. } = action {
                text = text.saturating_add(value.len());
            }
            if matches!(action, WireCueAction::RunScript { .. }) {
                scripts += 1;
            }
            if matches!(
                action,
                WireCueAction::Wait { .. } | WireCueAction::Delay { .. }
            ) {
                taker = None;
            } else if matches!(
                action,
                WireCueAction::Take { .. } | WireCueAction::PlaylistStart
            ) {
                match taker {
                    Some(leader) if leader == cue.id => {
                        return Err(CueSpecError::ConflictingTakes { cue: cue.id });
                    }
                    Some(leader) => {
                        return Err(CueSpecError::ConflictingFollowTakes {
                            leader,
                            follower: cue.id,
                        });
                    }
                    None => taker = Some(cue.id),
                }
            }
        }
        carried = if cue.auto_follow { taker } else { None };
    }
    if actions > MAX_CUE_LIST_ACTIONS {
        return Err(CueSpecError::TooManyListActions { count: actions });
    }
    if text > MAX_CUE_LIST_TEXT_BYTES {
        return Err(CueSpecError::TooMuchText { bytes: text });
    }
    if scripts > MAX_CUE_LIST_SCRIPT_STEPS {
        return Err(CueSpecError::TooManyScriptSteps { count: scripts });
    }
    Ok(())
}

fn standby_cue(list: &CueListStatus) -> Result<u64, CueRefusal> {
    let cue = list
        .state
        .standby
        .ok_or(CueRefusal::NoStandby { list: list.id })?;
    require_cue(list, cue)?;
    Ok(cue)
}

fn require_cue(list: &CueListStatus, cue: u64) -> Result<(), CueRefusal> {
    if list.spec.cues.iter().any(|candidate| candidate.id == cue) {
        Ok(())
    } else {
        Err(CueRefusal::UnknownCue { list: list.id, cue })
    }
}

fn target_cue(list: &CueListStatus, cue: Option<u64>) -> Result<u64, CueRefusal> {
    match cue {
        Some(cue) => {
            require_cue(list, cue)?;
            Ok(cue)
        }
        None => standby_cue(list),
    }
}

fn validate_bindings(
    context: CueContext<'_>,
    targets: WireTargetBindings,
) -> Result<(), CueRefusal> {
    let Some(inputs) = context.input_roster() else {
        return Ok(());
    };
    for input in [targets.preview, targets.program, targets.selected]
        .into_iter()
        .flatten()
    {
        let input = input.to_domain();
        if !inputs.contains(&input) {
            return Err(CueRefusal::UnknownInput(input));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // one stale-reference matrix over action variants
fn validate_action_references(
    context: CueContext<'_>,
    action: &WireCueAction,
) -> Result<(), CueRefusal> {
    let fixed_input = action
        .target()
        .and_then(WireInputTarget::fixed)
        .map(WireInputId::to_domain);
    if let Some(input) = fixed_input
        && let Some(inputs) = context.input_roster()
        && !inputs.contains(&input)
    {
        return Err(CueRefusal::UnknownInput(input));
    }
    if let Some(input) = fixed_input {
        let title = matches!(
            action,
            WireCueAction::TitleOn { .. }
                | WireCueAction::TitleText { .. }
                | WireCueAction::TitleNumber { .. }
                | WireCueAction::TitleHidden { .. }
                | WireCueAction::TitleOff { .. }
        );
        if title && let Some(titles) = context.titles {
            let found = titles
                .iter()
                .find(|candidate| candidate.input == input)
                .ok_or(CueRefusal::UnknownTitle(input))?;
            match action {
                WireCueAction::TitleText { field, .. } => {
                    if !found
                        .fields
                        .iter()
                        .any(|candidate| candidate.field == *field)
                    {
                        return Err(CueRefusal::UnknownTitleField {
                            input,
                            field: *field,
                        });
                    }
                }
                WireCueAction::TitleNumber { field, .. } => {
                    let field = *field;
                    let status = found
                        .fields
                        .iter()
                        .find(|candidate| candidate.field == field)
                        .ok_or(CueRefusal::UnknownTitleField { input, field })?;
                    if !matches!(
                        &status.value,
                        TitleFieldValue::Number(_) | TitleFieldValue::Text(_)
                    ) {
                        return Err(CueRefusal::InvalidTitleNumberField { input, field });
                    }
                }
                WireCueAction::TitleHidden {
                    field,
                    number: true,
                    ..
                } => {
                    let field = *field;
                    let status = found
                        .fields
                        .iter()
                        .find(|candidate| candidate.field == field)
                        .ok_or(CueRefusal::UnknownTitleField { input, field })?;
                    if !matches!(
                        &status.value,
                        TitleFieldValue::Number(_) | TitleFieldValue::Text(_)
                    ) {
                        return Err(CueRefusal::InvalidTitleNumberField { input, field });
                    }
                }
                WireCueAction::TitleHidden { field, .. }
                    if !found
                        .fields
                        .iter()
                        .any(|candidate| candidate.field == *field) =>
                {
                    return Err(CueRefusal::UnknownTitleField {
                        input,
                        field: *field,
                    });
                }
                _ => {}
            }
        }
    }
    if let WireCueAction::RunScript { script } = action
        && let Some(scripts) = context.scripts
    {
        let found = scripts
            .iter()
            .find(|candidate| candidate.id == *script)
            .ok_or(CueRefusal::UnknownScript(*script))?;
        if !found.source_hidden && script_waits(&found.spec.source) {
            return Err(CueRefusal::ScriptWaits(*script));
        }
    }
    if let WireCueAction::Stream { target, .. } = action
        && let Some(streams) = context.stream_roster()
        && !streams.iter().any(|stream| stream.target == target.get())
    {
        return Err(CueRefusal::UnknownStreamTarget(*target));
    }
    if let WireCueAction::Clock { name, .. } = action
        && let Some(clocks) = context.production_clocks
        && !clocks.iter().any(|clock| clock == name)
    {
        return Err(CueRefusal::UnknownClock);
    }
    Ok(())
}

fn validate_list_references(context: CueContext<'_>, spec: &CueListSpec) -> Result<(), CueRefusal> {
    for cue in &spec.cues {
        for action in &cue.actions {
            validate_action_references(context, action)?;
        }
    }
    Ok(())
}

fn validate_chain_references(
    context: CueContext<'_>,
    list: &CueListStatus,
    cue: u64,
) -> Result<(), CueRefusal> {
    let Some(chain) = cue_chain(list, cue) else {
        return Err(CueRefusal::UnknownCue { list: list.id, cue });
    };
    for found in chain {
        for action in &found.actions {
            validate_action_references(context, action)?;
        }
    }
    Ok(())
}

fn validate_command(context: CueContext<'_>, intent: &CueIntent) -> Result<(), CueRefusal> {
    match intent {
        CueIntent::Set { list, spec } => {
            if *list == 0 {
                return Err(CueRefusal::InvalidListId);
            }
            let existing = context
                .cue_lists
                .and_then(|lists| lists.iter().find(|candidate| candidate.id == *list));
            if let Some(existing) = existing {
                if let Some(pending) = existing.state.pending {
                    return Err(CueRefusal::Running {
                        list: *list,
                        cue: pending.cue,
                    });
                }
                if let Some(armed) = existing.state.armed
                    && !spec.cues.iter().any(|cue| cue.id == armed.cue)
                {
                    return Err(CueRefusal::Armed {
                        list: *list,
                        cue: armed.cue,
                    });
                }
            }
            validate_cue_spec(spec).map_err(CueRefusal::InvalidSpec)?;
            validate_list_references(context, spec)?;
            if existing.is_none()
                && context
                    .cue_lists
                    .is_some_and(|lists| lists.len() >= MAX_CUE_LISTS)
            {
                return Err(CueRefusal::ListsFull);
            }
        }
        CueIntent::Remove { list } => {
            if *list == 0 {
                return Err(CueRefusal::InvalidListId);
            }
            if let Some(lists) = context.cue_lists {
                let existing = lists
                    .iter()
                    .find(|candidate| candidate.id == *list)
                    .ok_or(CueRefusal::UnknownList(*list))?;
                if let Some(pending) = existing.state.pending {
                    return Err(CueRefusal::Running {
                        list: *list,
                        cue: pending.cue,
                    });
                }
                if let Some(armed) = existing.state.armed {
                    return Err(CueRefusal::Armed {
                        list: *list,
                        cue: armed.cue,
                    });
                }
            }
        }
        CueIntent::Control { list, operation } => {
            if *list == 0 {
                return Err(CueRefusal::InvalidListId);
            }
            let list_status = context
                .cue_lists
                .map(|lists| {
                    lists
                        .iter()
                        .find(|candidate| candidate.id == *list)
                        .ok_or(CueRefusal::UnknownList(*list))
                })
                .transpose()?;
            validate_operation(context, list_status, *list, *operation)?;
        }
    }
    Ok(())
}

fn validate_operation(
    context: CueContext<'_>,
    list_status: Option<&CueListStatus>,
    list: u64,
    operation: CueOperation,
) -> Result<(), CueRefusal> {
    match operation {
        CueOperation::Go { cue, targets } => {
            if let Some(list_status) = list_status {
                let target = target_cue(list_status, cue)?;
                validate_bindings(context, targets)?;
                validate_chain_references(context, list_status, target)?;
            } else {
                validate_bindings(context, targets)?;
            }
        }
        CueOperation::Arm {
            cue,
            in_ms,
            targets,
        } => {
            if let Some(list_status) = list_status {
                let target = target_cue(list_status, cue)?;
                validate_arm_delay(in_ms)?;
                validate_bindings(context, targets)?;
                validate_chain_references(context, list_status, target)?;
            } else {
                validate_arm_delay(in_ms)?;
                validate_bindings(context, targets)?;
            }
        }
        CueOperation::Standby { cue } => {
            if let Some(list_status) = list_status {
                require_cue(list_status, cue)?;
            }
        }
        CueOperation::Disarm => {
            if let Some(list_status) = list_status
                && list_status.state.armed.is_none()
            {
                return Err(CueRefusal::NotArmed { list });
            }
        }
        CueOperation::Back | CueOperation::Skip | CueOperation::Stop | CueOperation::Reset => {}
    }
    Ok(())
}

/// Coalesces an adjacent cue workflow intent when it is a replaceable value.
///
/// Every cue intent is ordered: list edits are undoable project steps and
/// controls are observable journaled operations, so no two intents are ever
/// merged. The policy lives here so both renderers and the worker queue
/// agree.
#[must_use]
pub fn coalesce_adjacent(_tail: &mut CueIntent, _incoming: &CueIntent) -> bool {
    false
}

/// The lowest list id not in use, or `None` at the list limit.
#[must_use]
pub fn new_list_id(lists: &[CueListStatus]) -> Option<u64> {
    if lists.len() >= MAX_CUE_LISTS {
        return None;
    }
    (1..=MAX_CUE_LISTS as u64 + 1).find(|id| lists.iter().all(|list| list.id != *id))
}

/// One more than the highest cue id in `cues` (cue ids only need to be
/// unique within their list).
#[must_use]
pub fn new_cue_id(cues: &[WireCue]) -> u64 {
    cues.iter().map(|cue| cue.id).max().map_or(1, |id| id + 1)
}

/// Unresolved cue command targets observed from the pending command queue.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PendingCueState {
    /// Lists with an unresolved edit or live control, in first-pending order
    /// without duplicates.
    pub pending_lists: Vec<u64>,
}

impl PendingCueState {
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
            CommandPayload::SetCueList { list, .. }
            | CommandPayload::RemoveCueList { list }
            | CommandPayload::CueControl { list, .. }
                if !self.pending_lists.contains(list) =>
            {
                self.pending_lists.push(*list);
            }
            _ => {}
        }
    }

    /// Whether an unresolved command addresses `list`.
    #[must_use]
    pub fn is_pending(&self, list: u64) -> bool {
        self.pending_lists.contains(&list)
    }
}

/// A working copy of one cue list that follows its replicated definition and
/// remembers sent specs until their echoes land.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CueListDraft {
    pub list: u64,
    seen: CueListSpec,
    sent: Vec<CueListSpec>,
    pub spec: CueListSpec,
}

impl CueListDraft {
    /// Starts a draft from `list`.
    #[must_use]
    pub fn new(list: &CueListStatus) -> Self {
        Self {
            list: list.id,
            seen: list.spec.clone(),
            sent: Vec::new(),
            spec: list.spec.clone(),
        }
    }

    /// Whether the draft differs from the latest replicated or sent spec.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.spec != *self.sent.last().unwrap_or(&self.seen)
    }

    /// Number of sent specs still awaiting an echo.
    #[must_use]
    pub fn pending_sent(&self) -> usize {
        self.sent.len()
    }

    /// Keeps the working copy in step with the replicated `list`. An echo of
    /// a sent edit keeps later edits in the copy; any other replicated change,
    /// or a sent edit that resolved without an echo (`pending` is whether
    /// command results are still outstanding), re-anchors the draft. Returns
    /// whether the draft changed.
    pub fn sync(&mut self, list: &CueListStatus, pending: bool) -> bool {
        if list.id != self.list {
            *self = Self::new(list);
            return true;
        }
        if self.seen != list.spec {
            self.seen.clone_from(&list.spec);
            if let Some(echo) = self.sent.iter().position(|sent| *sent == list.spec) {
                self.sent.drain(..=echo);
            } else {
                *self = Self::new(list);
            }
            return true;
        }
        if !self.sent.is_empty() && !pending {
            *self = Self::new(list);
            return true;
        }
        false
    }

    /// The edit that sends the working copy, unless it holds nothing new or
    /// would take Program twice on one frame. Sent history is bounded to
    /// [`MAX_CUE_DRAFT_HISTORY`], dropping the oldest recorded spec.
    #[must_use]
    pub fn commit(&mut self) -> Option<CueIntent> {
        if !self.is_dirty() || !take_conflicts(&self.spec.cues).is_empty() {
            return None;
        }
        if self.sent.len() >= MAX_CUE_DRAFT_HISTORY {
            self.sent.remove(0);
        }
        let spec = self.spec.clone();
        self.sent.push(spec.clone());
        Some(CueIntent::Set {
            list: self.list,
            spec,
        })
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        AutoTransitionKind, CueArmedStatus, CueFaultStatus, CuePendingStatus, EditHistoryStatus,
        EngineIdentity, FadeToBlackCurve, FadeToBlackPosition, FadeToBlackState, FaultDetail,
        MAX_CUE_NAME_BYTES, ScriptSpec, StreamRealizedState, TitleFieldStatus, TitlePhase,
        TransitionFavoriteStatus, WireCueClockOperation,
    };
    use fm_types::{CUE_GAIN_MAX_MILLIDB, CueGain, ProjectId};

    use super::*;
    use crate::command_queue::{PendingQueue, QueueFull};
    use crate::i18n::Language;
    use crate::{
        BusSelection, EditLocks, InputLifecycleStatus, ManualTransitionStatus, ProjectCursor,
        SwitcherState,
    };

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn field(value: u128) -> WireTitleFieldId {
        WireTitleFieldId::new(NonZeroU128::new(value).unwrap())
    }

    fn stream_id(value: u128) -> WireStreamTargetId {
        WireStreamTargetId::new(NonZeroU128::new(value).unwrap())
    }

    fn fixed(input: InputId) -> WireInputTarget {
        WireInputTarget::Fixed(WireInputId::from_domain(input))
    }

    fn cue(id: u64, name: &str, auto_follow: bool, actions: Vec<WireCueAction>) -> WireCue {
        WireCue {
            id,
            name: name.into(),
            auto_follow,
            actions,
        }
    }

    fn cue_list(id: u64, spec: CueListSpec) -> CueListStatus {
        let standby = spec.cues.first().map(|cue| cue.id);
        CueListStatus {
            id,
            spec,
            state: CueRunStatus {
                standby,
                ..CueRunStatus::default()
            },
        }
    }

    fn simple_spec() -> CueListSpec {
        CueListSpec {
            name: "Simple".into(),
            cues: vec![cue(
                1,
                "Cue",
                false,
                vec![WireCueAction::FadeToBlack {
                    active: true,
                    duration_frames: 25,
                }],
            )],
        }
    }

    fn spec_with_action(action: WireCueAction) -> CueListSpec {
        CueListSpec {
            name: "Test".into(),
            cues: vec![cue(1, "Cue", false, vec![action])],
        }
    }

    fn fixture_scripts() -> Vec<ScriptStatus> {
        vec![
            ScriptStatus {
                id: 1,
                spec: ScriptSpec {
                    name: "Preview".into(),
                    source: "preview 2".into(),
                },
                source_hidden: false,
            },
            ScriptStatus {
                id: 2,
                spec: ScriptSpec {
                    name: "Waits".into(),
                    source: "wait 2\ncut 2".into(),
                },
                source_hidden: false,
            },
            ScriptStatus {
                id: 3,
                spec: ScriptSpec {
                    name: "Quiet".into(),
                    source: "cut 2".into(),
                },
                source_hidden: false,
            },
        ]
    }

    fn fixture_titles() -> Vec<TitleStatus> {
        vec![TitleStatus {
            input: input(3),
            name: "Lower".into(),
            field_revision: 2,
            fields: vec![
                TitleFieldStatus {
                    field: field(1),
                    name: "Home".into(),
                    value: TitleFieldValue::Number(7),
                    exposed: true,
                    revision: 1,
                },
                TitleFieldStatus {
                    field: field(2),
                    name: "Sponsor".into(),
                    value: TitleFieldValue::Text("Acme".into()),
                    exposed: true,
                    revision: 1,
                },
                TitleFieldStatus {
                    field: field(3),
                    name: "Logo".into(),
                    value: TitleFieldValue::Image {
                        asset_uri: "asset://logo".into(),
                    },
                    exposed: true,
                    revision: 1,
                },
            ],
            phase: TitlePhase::Idle,
            phase_frame: 0,
            phase_frames: 0,
            complete: true,
            animation: None,
            layout: None,
        }]
    }

    fn fixture_clocks() -> Vec<String> {
        vec!["Main".into()]
    }

    fn fixture_list() -> CueListStatus {
        CueListStatus {
            id: 2,
            spec: CueListSpec {
                name: "Show".into(),
                cues: vec![
                    cue(
                        1,
                        "Open",
                        true,
                        vec![
                            WireCueAction::Preview {
                                input: fixed(input(2)),
                            },
                            WireCueAction::Take {
                                input: None,
                                effect: TransitionFavoriteEffect::Cut,
                                duration_frames: 0,
                            },
                        ],
                    ),
                    cue(
                        2,
                        "Title",
                        false,
                        vec![
                            WireCueAction::TitleText {
                                input: fixed(input(3)),
                                field: field(2),
                                text: "Hello".into(),
                            },
                            WireCueAction::AudioGain {
                                input: fixed(input(1)),
                                gain: CueGain::Set(0),
                            },
                            WireCueAction::Wait { frames: 25 },
                            WireCueAction::RunScript { script: 1 },
                        ],
                    ),
                    cue(
                        3,
                        "Quiet",
                        false,
                        vec![WireCueAction::FadeToBlack {
                            active: true,
                            duration_frames: 25,
                        }],
                    ),
                ],
            },
            state: CueRunStatus {
                standby: Some(1),
                live: Some(1),
                played: vec![1],
                armed: Some(CueArmedStatus {
                    cue: 1,
                    due_frame: 100,
                    targets: None,
                }),
                ..CueRunStatus::default()
            },
        }
    }

    #[allow(clippy::too_many_lines)] // one complete deterministic replicated view
    fn fixture_view() -> ClientView {
        let inputs = vec![input(1), input(2), input(3)];
        let input_names = vec!["One".into(), "Two".into(), "Three".into()];
        let selection = BusSelection::new(input(1), input(2));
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
            input_names,
            outputs: Vec::new(),
            input_audio_strips: Vec::new(),
            stingers: Vec::new(),
            streams: vec![StreamStatus {
                target: NonZeroU128::new(9).unwrap(),
                name: "Main".into(),
                desired_running: false,
                realized: StreamRealizedState::Stopped,
                detail: None,
            }],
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
            edit_history: EditHistoryStatus::EMPTY,
            transition_favorites: TransitionFavoriteStatus::defaults(),
            input_lifecycle: inputs
                .iter()
                .map(|_| InputLifecycleStatus::default())
                .collect(),
            input_categories: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: FadeToBlackCurve::default(),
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
            stream_targets: Vec::new(),
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    fn available_gate() -> CueGate {
        CueGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        )
    }

    fn gate(
        connection_status: StudioConnectionStatus,
        has_view: bool,
        permissions: SessionPermissions,
    ) -> CueGate {
        CueGate::new(connection_status, has_view, permissions)
    }

    fn context<'a>(
        view: &'a ClientView,
        lists: &'a [CueListStatus],
        scripts: &'a [ScriptStatus],
        titles: &'a [TitleStatus],
        clocks: &'a [String],
    ) -> CueContext<'a> {
        CueContext::from_view(view)
            .with_cue_lists(lists)
            .with_scripts(scripts)
            .with_titles(titles)
            .with_production_clocks(clocks)
    }

    #[test]
    fn fixture_is_deterministic_and_covers_lists_scripts_titles_and_streams() {
        let view = fixture_view();
        let list = fixture_list();
        let scripts = fixture_scripts();
        let titles = fixture_titles();
        let clocks = fixture_clocks();
        assert_eq!(view, fixture_view());
        assert_eq!(list, fixture_list());
        assert_eq!(scripts, fixture_scripts());
        assert_eq!(titles, fixture_titles());
        assert_eq!(clocks, fixture_clocks());
        assert_eq!(view.inputs, vec![input(1), input(2), input(3)]);
        assert_eq!(view.streams[0].target, NonZeroU128::new(9).unwrap());
        assert_eq!(list.spec.cues.len(), 3);
        assert_eq!(validate_cue_spec(&list.spec), Ok(()));

        let preview = preview_cue(&list, &scripts, 1).unwrap();
        assert_eq!(
            preview,
            CuePreview {
                cue: 1,
                cues: vec![1, 2],
                actions: 6,
                waits: true,
                permissions: CueChainPermissions {
                    select_preview: true,
                    control_audio: true,
                    edit_project: true,
                },
            }
        );
        assert_eq!(
            cue_chain_permissions(&list, &scripts, 1),
            Some(preview.permissions)
        );
        assert_eq!(cue_chain_permissions(&list, &scripts, 9), None);
        assert_eq!(preview_cue(&list, &scripts, 9), None);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one gate ordering matrix
    fn gates_follow_connection_view_permission_padlock_and_state_order() {
        let view = fixture_view();
        let list = fixture_list();
        let scripts = fixture_scripts();
        let titles = fixture_titles();
        let clocks = fixture_clocks();
        let lists = [list.clone()];
        let intent = CueIntent::Remove { list: 2 };

        for (connection_status, refusal) in [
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
            let gate = gate(connection_status, true, SessionPermissions::all());
            assert_eq!(gate.base_refusal(), Some(refusal));
            assert_eq!(
                gate.availability(),
                CueAvailability {
                    control: false,
                    edit: false,
                }
            );
            let ctx = context(&view, &lists, &scripts, &titles, &clocks);
            assert_eq!(
                gate.resolve(ctx, intent.clone()),
                Err(CueRefusal::Session(refusal))
            );
        }

        let no_view = gate(
            StudioConnectionStatus::Ready,
            false,
            SessionPermissions::all(),
        );
        assert_eq!(no_view.base_refusal(), Some(Refusal::NotSynchronized));
        let ctx = context(&view, &lists, &scripts, &titles, &clocks);
        assert_eq!(
            no_view.resolve(ctx, intent.clone()),
            Err(CueRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            available_gate().resolve(CueContext::empty(), intent.clone()),
            Err(CueRefusal::Session(Refusal::NotSynchronized))
        );

        let denied = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                select_preview: true,
                transition: true,
                control_audio: true,
                edit_project: false,
            },
        );
        assert_eq!(
            denied.availability(),
            CueAvailability {
                control: true,
                edit: false,
            }
        );
        assert_eq!(
            denied.resolve(ctx, intent.clone()),
            Err(CueRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );

        let mut locked_view = fixture_view();
        locked_view.edit_locks.project = true;
        let locked_lists = [list.clone()];
        let locked_ctx = context(&locked_view, &locked_lists, &scripts, &titles, &clocks);
        // Permission denial comes before the padlock.
        assert_eq!(
            denied.resolve(locked_ctx, intent.clone()),
            Err(CueRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        // The padlock comes before the armed cue state.
        assert_eq!(
            available_gate().resolve(locked_ctx, intent.clone()),
            Err(CueRefusal::ProjectLocked)
        );
        assert_eq!(
            available_gate().resolve(ctx, intent.clone()),
            Err(CueRefusal::Armed { list: 2, cue: 1 })
        );

        // Cue controls ignore switching transition in-flight state.
        let control = ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        )
        .with_manual_transition_in_flight(true)
        .with_transition_in_flight(true);
        let cue_gate = CueGate::from_control(control);
        assert_eq!(cue_gate, available_gate());
        let round_trip = cue_gate.control_gate();
        assert_eq!(round_trip.connection, StudioConnectionStatus::Ready);
        assert!(round_trip.has_view);
        assert!(!round_trip.manual_transition_in_flight);
        assert!(!round_trip.transition_in_flight);

        let control_intent = CueIntent::Control {
            list: 2,
            operation: CueOperation::Back,
        };
        assert_eq!(
            denied.intent_refusal(&intent),
            Some(Refusal::PermissionDenied(ControlPermission::EditProject))
        );
        assert_eq!(denied.intent_refusal(&control_intent), None);
    }

    #[test]
    fn refusal_messages_reuse_cue_and_switching_catalog_keys() {
        assert_eq!(
            CueRefusal::Running { list: 2, cue: 3 }.message(),
            Msg::CueReasonRunning
        );
        assert_eq!(
            CueRefusal::Armed { list: 2, cue: 1 }.message(),
            Msg::CueReasonArmed
        );
        assert_eq!(
            CueRefusal::NotArmed { list: 2 }.message(),
            Msg::CueReasonNotArmed
        );
        assert_eq!(CueRefusal::ListsFull.message(), Msg::CueReasonListsFull);
        assert_eq!(
            CueRefusal::InvalidArmDelay.message(),
            Msg::CueReasonArmDelay
        );
        assert_eq!(
            CueRefusal::ChainPreview.message(),
            Msg::CueReasonChainPreview
        );
        assert_eq!(CueRefusal::ChainAudio.message(), Msg::CueReasonChainAudio);
        assert_eq!(CueRefusal::ChainTitle.message(), Msg::CueReasonChainTitle);
        assert_eq!(
            CueRefusal::InvalidSpec(CueSpecError::FiredValue { cue: 1, action: 0 }).message(),
            Msg::CueReasonFiredOnlyInShortcuts
        );
        assert_eq!(
            CueRefusal::InvalidSpec(CueSpecError::TooManyCues { count: 65 }).message(),
            Msg::CueReasonCuesFull
        );
        assert_eq!(
            CueRefusal::InvalidSpec(CueSpecError::TooManyScriptSteps { count: 9 }).message(),
            Msg::CueReasonNoScriptsLeft
        );
        assert_eq!(
            CueRefusal::UnknownInput(input(9)).message(),
            Msg::ReasonUnknownInput
        );
        assert_eq!(
            CueRefusal::UnknownTitle(input(2)).message(),
            Msg::TitleRejUnknownTitle
        );
        assert_eq!(
            CueRefusal::UnknownTitleField {
                input: input(3),
                field: field(9),
            }
            .message(),
            Msg::TitleRejUnknownField
        );
        assert_eq!(
            CueRefusal::ScriptWaits(2).message(),
            Msg::CuePvRefScriptWaits
        );
        assert_eq!(
            CueRefusal::ProjectLocked.message(),
            Msg::ReasonProjectLocked
        );
        assert_eq!(
            CueRefusal::Session(Refusal::PermissionDenied(ControlPermission::Transition))
                .text(Locale::new(Language::Spanish)),
            "esta sesión no tiene el permiso transition"
        );
        assert_ne!(
            CueRefusal::ChainPreview.text(Locale::new(Language::Spanish)),
            CueRefusal::ChainPreview.english()
        );
        assert_eq!(
            CueRefusal::from(Refusal::NotReady).message(),
            Refusal::NotReady.message()
        );
        assert_eq!(
            CueRefusal::ChainTitle.to_string(),
            CueRefusal::ChainTitle.english()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one validation matrix across bounds and actions
    fn validate_cue_spec_checks_bounds_actions_text_scripts_takes_and_fired_value() {
        let valid = fixture_list().spec;
        assert_eq!(validate_cue_spec(&valid), Ok(()));
        assert_eq!(validate_cue_spec(&simple_spec()), Ok(()));

        let blank = CueListSpec {
            name: " ".into(),
            cues: Vec::new(),
        };
        assert_eq!(
            validate_cue_spec(&blank),
            Err(CueSpecError::InvalidName { cue: None })
        );
        let long_name = "x".repeat(MAX_CUE_NAME_BYTES + 1);
        assert_eq!(
            validate_cue_spec(&CueListSpec {
                name: long_name,
                cues: Vec::new(),
            }),
            Err(CueSpecError::InvalidName { cue: None })
        );
        let control_name = CueListSpec {
            name: "bad\nname".into(),
            cues: Vec::new(),
        };
        assert_eq!(
            validate_cue_spec(&control_name),
            Err(CueSpecError::InvalidName { cue: None })
        );

        let too_many_cues: Vec<WireCue> = (0..=MAX_CUES as u64)
            .map(|id| cue(id, "Cue", false, Vec::new()))
            .collect();
        assert_eq!(
            validate_cue_spec(&CueListSpec {
                name: "List".into(),
                cues: too_many_cues,
            }),
            Err(CueSpecError::TooManyCues {
                count: MAX_CUES + 1
            })
        );

        let duplicate = CueListSpec {
            name: "List".into(),
            cues: vec![
                cue(1, "One", false, Vec::new()),
                cue(1, "Two", false, Vec::new()),
            ],
        };
        assert_eq!(
            validate_cue_spec(&duplicate),
            Err(CueSpecError::DuplicateCue(1))
        );

        let bad_cue_name = CueListSpec {
            name: "List".into(),
            cues: vec![cue(4, "", false, Vec::new())],
        };
        assert_eq!(
            validate_cue_spec(&bad_cue_name),
            Err(CueSpecError::InvalidName { cue: Some(4) })
        );

        let many_actions = CueListSpec {
            name: "List".into(),
            cues: vec![cue(
                1,
                "Cue",
                false,
                vec![WireCueAction::PlaylistStop; MAX_CUE_ACTIONS + 1],
            )],
        };
        assert_eq!(
            validate_cue_spec(&many_actions),
            Err(CueSpecError::TooManyActions {
                cue: 1,
                count: MAX_CUE_ACTIONS + 1
            })
        );

        let many_list_actions: Vec<WireCue> = (1..=17)
            .map(|id| {
                cue(
                    id,
                    "Cue",
                    false,
                    vec![WireCueAction::PlaylistStop; MAX_CUE_ACTIONS],
                )
            })
            .collect();
        assert_eq!(
            validate_cue_spec(&CueListSpec {
                name: "List".into(),
                cues: many_list_actions,
            }),
            Err(CueSpecError::TooManyListActions {
                count: 17 * MAX_CUE_ACTIONS
            })
        );

        let long_text = "a".repeat(MAX_CUE_TEXT_BYTES);
        let mut text_cues = vec![cue(
            1,
            "One",
            false,
            (0..MAX_CUE_ACTIONS)
                .map(|_| WireCueAction::TitleText {
                    input: fixed(input(3)),
                    field: field(1),
                    text: long_text.clone(),
                })
                .collect(),
        )];
        text_cues.push(cue(
            2,
            "Two",
            false,
            vec![WireCueAction::TitleText {
                input: fixed(input(3)),
                field: field(1),
                text: long_text,
            }],
        ));
        assert_eq!(
            validate_cue_spec(&CueListSpec {
                name: "List".into(),
                cues: text_cues,
            }),
            Err(CueSpecError::TooMuchText {
                bytes: 17 * MAX_CUE_TEXT_BYTES
            })
        );

        let many_scripts: Vec<WireCue> = (1..=9)
            .map(|id| {
                cue(
                    id,
                    "Cue",
                    false,
                    vec![WireCueAction::RunScript { script: 1 }],
                )
            })
            .collect();
        assert_eq!(
            validate_cue_spec(&CueListSpec {
                name: "List".into(),
                cues: many_scripts,
            }),
            Err(CueSpecError::TooManyScriptSteps { count: 9 })
        );

        let invalid_actions = [
            WireCueAction::Take {
                input: None,
                effect: TransitionFavoriteEffect::Cut,
                duration_frames: 1,
            },
            WireCueAction::Take {
                input: None,
                effect: TransitionFavoriteEffect::Mix(AutoTransitionKind::Fade),
                duration_frames: 0,
            },
            WireCueAction::Take {
                input: None,
                effect: TransitionFavoriteEffect::Mix(AutoTransitionKind::Fade),
                duration_frames: MAX_CUE_TRANSITION_FRAMES + 1,
            },
            WireCueAction::FadeToBlack {
                active: true,
                duration_frames: 0,
            },
            WireCueAction::Wait { frames: 0 },
            WireCueAction::Wait {
                frames: MAX_CUE_WAIT_FRAMES + 1,
            },
            WireCueAction::Delay { millis: 0 },
            WireCueAction::Delay {
                millis: MAX_CUE_DELAY_MS + 1,
            },
            WireCueAction::RunScript { script: 0 },
            WireCueAction::Clock {
                name: "bad name".into(),
                operation: WireCueClockOperation::Start,
            },
            WireCueAction::Clock {
                name: "clock".into(),
                operation: WireCueClockOperation::SetValue(MAX_CUE_CLOCK_VALUE_NS + 1),
            },
            WireCueAction::TitleNumber {
                input: fixed(input(3)),
                field: field(1),
                add: true,
                value: 0,
            },
            WireCueAction::TitleNumber {
                input: fixed(input(3)),
                field: field(1),
                add: false,
                value: MAX_CUE_TITLE_NUMBER + 1,
            },
            WireCueAction::TitleText {
                input: fixed(input(3)),
                field: field(1),
                text: "t".repeat(MAX_CUE_TEXT_BYTES + 1),
            },
            WireCueAction::TitleText {
                input: fixed(input(3)),
                field: field(1),
                text: "bad\n".into(),
            },
            WireCueAction::Page {
                input: fixed(input(2)),
                navigation: PagedNavigation::Goto(MAX_PAGED_PAGES),
            },
            WireCueAction::AudioGain {
                input: fixed(input(1)),
                gain: CueGain::Set(CUE_GAIN_MAX_MILLIDB + 1),
            },
        ];
        for action in invalid_actions {
            assert_eq!(
                validate_cue_spec(&spec_with_action(action)),
                Err(CueSpecError::InvalidAction { cue: 1, action: 0 })
            );
        }

        assert_eq!(
            validate_cue_spec(&spec_with_action(WireCueAction::AudioGain {
                input: fixed(input(1)),
                gain: CueGain::Fired {
                    min: -1_000,
                    max: 1_000,
                },
            })),
            Err(CueSpecError::FiredValue { cue: 1, action: 0 })
        );

        let two_takes = vec![
            WireCueAction::Take {
                input: None,
                effect: TransitionFavoriteEffect::Cut,
                duration_frames: 0,
            },
            WireCueAction::PlaylistStart,
        ];
        assert_eq!(
            validate_cue_spec(&CueListSpec {
                name: "List".into(),
                cues: vec![cue(1, "Cue", false, two_takes.clone())],
            }),
            Err(CueSpecError::ConflictingTakes { cue: 1 })
        );
        let follow_take = CueListSpec {
            name: "List".into(),
            cues: vec![
                cue(
                    1,
                    "One",
                    true,
                    vec![WireCueAction::Take {
                        input: None,
                        effect: TransitionFavoriteEffect::Cut,
                        duration_frames: 0,
                    }],
                ),
                cue(2, "Two", false, vec![WireCueAction::PlaylistStart]),
            ],
        };
        assert_eq!(
            validate_cue_spec(&follow_take),
            Err(CueSpecError::ConflictingFollowTakes {
                leader: 1,
                follower: 2,
            })
        );
        assert_eq!(take_conflicts(&follow_take.cues), vec![(2, 1)]);
        assert_eq!(
            take_conflicts(&[cue(1, "Cue", false, two_takes.clone())]),
            vec![(1, 1)]
        );
        let waited = CueListSpec {
            name: "List".into(),
            cues: vec![cue(
                1,
                "Cue",
                false,
                vec![
                    WireCueAction::Take {
                        input: None,
                        effect: TransitionFavoriteEffect::Cut,
                        duration_frames: 0,
                    },
                    WireCueAction::Wait { frames: 1 },
                    WireCueAction::PlaylistStart,
                ],
            )],
        };
        assert_eq!(validate_cue_spec(&waited), Ok(()));
        assert!(take_conflicts(&waited.cues).is_empty());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one set/remove payload and state matrix
    fn set_and_remove_map_exact_payloads_and_refuse_stale_list_state() {
        let spec = simple_spec();
        let payload = CueIntent::Set {
            list: 4,
            spec: spec.clone(),
        }
        .command_payload(CueContext::empty())
        .unwrap();
        assert_eq!(
            payload,
            CommandPayload::SetCueList {
                list: 4,
                spec: Box::new(spec.clone()),
                position: None,
            }
        );
        assert_eq!(
            CueIntent::Remove { list: 4 }.command_payload(CueContext::empty()),
            Ok(CommandPayload::RemoveCueList { list: 4 })
        );
        assert_eq!(
            CueIntent::Set {
                list: 0,
                spec: spec.clone(),
            }
            .command_payload(CueContext::empty()),
            Err(CueRefusal::InvalidListId)
        );
        assert_eq!(
            CueIntent::Remove { list: 0 }.command_payload(CueContext::empty()),
            Err(CueRefusal::InvalidListId)
        );

        let view = fixture_view();
        let fixture = fixture_list();
        let scripts = fixture_scripts();
        let titles = fixture_titles();
        let clocks = fixture_clocks();
        let lists = [fixture.clone()];
        let ctx = context(&view, &lists, &scripts, &titles, &clocks);
        assert_eq!(
            CueIntent::Remove { list: 99 }.command_payload(ctx),
            Err(CueRefusal::UnknownList(99))
        );
        assert_eq!(
            CueIntent::Remove { list: 2 }.command_payload(ctx),
            Err(CueRefusal::Armed { list: 2, cue: 1 })
        );

        let pending = CueListStatus {
            state: CueRunStatus {
                pending: Some(CuePendingStatus {
                    cue: 2,
                    action: 3,
                    due_frame: 200,
                }),
                ..fixture.state.clone()
            },
            ..fixture.clone()
        };
        let pending_lists = [pending.clone()];
        let pending_ctx = context(&view, &pending_lists, &scripts, &titles, &clocks);
        for intent in [
            CueIntent::Remove { list: 2 },
            CueIntent::Set {
                list: 2,
                spec: CueListSpec {
                    name: " ".into(),
                    cues: Vec::new(),
                },
            },
        ] {
            assert_eq!(
                intent.command_payload(pending_ctx),
                Err(CueRefusal::Running { list: 2, cue: 2 })
            );
        }

        let removing_armed = CueListSpec {
            name: "Show".into(),
            cues: vec![cue(2, "Title", false, Vec::new())],
        };
        assert_eq!(
            CueIntent::Set {
                list: 2,
                spec: removing_armed,
            }
            .command_payload(ctx),
            Err(CueRefusal::Armed { list: 2, cue: 1 })
        );
        let keeping_armed = CueListSpec {
            name: "Renamed".into(),
            cues: fixture.spec.cues.clone(),
        };
        assert!(
            CueIntent::Set {
                list: 2,
                spec: keeping_armed,
            }
            .command_payload(ctx)
            .is_ok()
        );

        let full: Vec<CueListStatus> = (1..=MAX_CUE_LISTS as u64)
            .map(|id| cue_list(id, simple_spec()))
            .collect();
        let full_ctx = context(&view, &full, &scripts, &titles, &clocks);
        assert_eq!(
            CueIntent::Set {
                list: 9,
                spec: simple_spec(),
            }
            .command_payload(full_ctx),
            Err(CueRefusal::ListsFull)
        );
        assert!(
            CueIntent::Set {
                list: 1,
                spec: simple_spec(),
            }
            .command_payload(full_ctx)
            .is_ok()
        );
        assert_eq!(
            CueIntent::Remove { list: 1 }.command_payload(full_ctx),
            Ok(CommandPayload::RemoveCueList { list: 1 })
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one stale-reference matrix
    fn set_and_control_validation_refuses_stale_actions_titles_scripts_streams_and_clocks() {
        fn check(action: WireCueAction, ctx: CueContext<'_>) -> Result<CommandPayload, CueRefusal> {
            CueIntent::Set {
                list: 4,
                spec: spec_with_action(action),
            }
            .command_payload(ctx)
        }

        let view = fixture_view();
        let fixture = fixture_list();
        let mut scripts = fixture_scripts();
        scripts.push(ScriptStatus {
            id: 4,
            spec: ScriptSpec {
                name: "Hidden".into(),
                source: String::new(),
            },
            source_hidden: true,
        });
        let titles = fixture_titles();
        let clocks = fixture_clocks();
        let lists = [fixture.clone()];
        let ctx = context(&view, &lists, &scripts, &titles, &clocks);

        assert_eq!(
            check(
                WireCueAction::Preview {
                    input: fixed(input(9)),
                },
                ctx,
            ),
            Err(CueRefusal::UnknownInput(input(9)))
        );
        assert!(
            check(
                WireCueAction::Preview {
                    input: WireInputTarget::Preview,
                },
                ctx,
            )
            .is_ok()
        );
        assert_eq!(
            check(
                WireCueAction::TitleText {
                    input: fixed(input(2)),
                    field: field(2),
                    text: "x".into(),
                },
                ctx,
            ),
            Err(CueRefusal::UnknownTitle(input(2)))
        );
        assert_eq!(
            check(
                WireCueAction::TitleText {
                    input: fixed(input(3)),
                    field: field(99),
                    text: "x".into(),
                },
                ctx,
            ),
            Err(CueRefusal::UnknownTitleField {
                input: input(3),
                field: field(99),
            })
        );
        assert_eq!(
            check(
                WireCueAction::TitleNumber {
                    input: fixed(input(3)),
                    field: field(3),
                    add: false,
                    value: 1,
                },
                ctx,
            ),
            Err(CueRefusal::InvalidTitleNumberField {
                input: input(3),
                field: field(3),
            })
        );
        for action in [
            WireCueAction::TitleNumber {
                input: fixed(input(3)),
                field: field(1),
                add: true,
                value: 1,
            },
            WireCueAction::TitleNumber {
                input: fixed(input(3)),
                field: field(2),
                add: false,
                value: 2,
            },
            WireCueAction::TitleText {
                input: fixed(input(3)),
                field: field(2),
                text: "x".into(),
            },
        ] {
            assert!(check(action, ctx).is_ok());
        }
        assert_eq!(
            check(WireCueAction::RunScript { script: 9 }, ctx),
            Err(CueRefusal::UnknownScript(9))
        );
        assert_eq!(
            check(WireCueAction::RunScript { script: 2 }, ctx),
            Err(CueRefusal::ScriptWaits(2))
        );
        assert!(check(WireCueAction::RunScript { script: 1 }, ctx).is_ok());
        assert!(check(WireCueAction::RunScript { script: 4 }, ctx).is_ok());
        assert_eq!(
            check(
                WireCueAction::Stream {
                    target: stream_id(8),
                    start: true,
                },
                ctx,
            ),
            Err(CueRefusal::UnknownStreamTarget(stream_id(8)))
        );
        assert!(
            check(
                WireCueAction::Stream {
                    target: stream_id(9),
                    start: true,
                },
                ctx,
            )
            .is_ok()
        );
        assert_eq!(
            check(
                WireCueAction::Clock {
                    name: "Missing".into(),
                    operation: WireCueClockOperation::Start,
                },
                ctx,
            ),
            Err(CueRefusal::UnknownClock)
        );
        assert!(
            check(
                WireCueAction::Clock {
                    name: "Main".into(),
                    operation: WireCueClockOperation::Pause,
                },
                ctx,
            )
            .is_ok()
        );
        // Without the optional tables only structural bounds are checked.
        assert!(
            check(
                WireCueAction::Preview {
                    input: fixed(input(9)),
                },
                CueContext::empty(),
            )
            .is_ok()
        );
        assert_eq!(
            check(
                WireCueAction::Take {
                    input: None,
                    effect: TransitionFavoriteEffect::Cut,
                    duration_frames: 1,
                },
                CueContext::empty(),
            ),
            Err(CueRefusal::InvalidSpec(CueSpecError::InvalidAction {
                cue: 1,
                action: 0,
            }))
        );

        // Resolve counts as an edit: session permission and padlock precede
        // stale references, and the padlock precedes the armed error.
        let mut locked_view = fixture_view();
        locked_view.edit_locks.project = true;
        let locked_ctx = context(&locked_view, &lists, &scripts, &titles, &clocks);
        let stale = CueIntent::Set {
            list: 4,
            spec: spec_with_action(WireCueAction::Preview {
                input: fixed(input(9)),
            }),
        };
        let no_edit = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                select_preview: true,
                transition: true,
                control_audio: true,
                edit_project: false,
            },
        );
        assert_eq!(
            no_edit.resolve(locked_ctx, stale.clone()),
            Err(CueRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert_eq!(
            available_gate().resolve(locked_ctx, stale.clone()),
            Err(CueRefusal::ProjectLocked)
        );
        assert_eq!(
            available_gate().resolve(ctx, stale),
            Err(CueRefusal::UnknownInput(input(9)))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one key and delay matrix
    fn keys_map_to_exact_operations_and_validate_standby_armed_and_delay() {
        assert_eq!(parse_arm_delay("1"), Some(1_000));
        assert_eq!(parse_arm_delay(" 2 "), Some(2_000));
        assert_eq!(parse_arm_delay("1:00"), Some(60_000));
        assert_eq!(parse_arm_delay("1:2:3"), Some(3_723_000));
        assert_eq!(parse_arm_delay("24:00:00"), Some(MAX_CUE_ARM_MS));
        assert_eq!(parse_arm_delay("1:60"), None);
        assert_eq!(parse_arm_delay("24:00:01"), None);
        assert_eq!(parse_arm_delay("0"), None);
        assert_eq!(parse_arm_delay(""), None);
        assert_eq!(parse_arm_delay("abc"), None);

        let list = fixture_list();
        assert_eq!(
            CueKey::Go.operation(&list, ""),
            Ok(CueOperation::Go {
                cue: None,
                targets: WireTargetBindings::default(),
            })
        );
        assert_eq!(
            CueKey::Previous.operation(&list, ""),
            Ok(CueOperation::Back)
        );
        assert_eq!(CueKey::Next.operation(&list, ""), Ok(CueOperation::Skip));
        assert_eq!(CueKey::Stop.operation(&list, ""), Ok(CueOperation::Stop));
        assert_eq!(CueKey::Reset.operation(&list, ""), Ok(CueOperation::Reset));
        assert_eq!(
            CueKey::Arm.operation(&list, "1:00"),
            Ok(CueOperation::Arm {
                cue: None,
                in_ms: 60_000,
                targets: WireTargetBindings::default(),
            })
        );
        assert_eq!(
            CueKey::ArmIn(5_000).operation(&list, ""),
            Ok(CueOperation::Arm {
                cue: None,
                in_ms: 5_000,
                targets: WireTargetBindings::default(),
            })
        );
        assert_eq!(
            CueKey::Disarm.operation(&list, ""),
            Ok(CueOperation::Disarm)
        );
        assert_eq!(
            CueKey::Arm.operation(&list, "bad"),
            Err(CueRefusal::InvalidArmDelay)
        );
        for in_ms in [0, MAX_CUE_ARM_MS + 1] {
            assert_eq!(
                CueKey::ArmIn(in_ms).operation(&list, ""),
                Err(CueRefusal::InvalidArmDelay)
            );
        }
        for in_ms in [1, MAX_CUE_ARM_MS] {
            assert!(CueKey::ArmIn(in_ms).operation(&list, "").is_ok());
        }

        let mut no_standby = fixture_list();
        no_standby.state.standby = None;
        for key in [CueKey::Go, CueKey::Arm, CueKey::ArmIn(1_000)] {
            assert_eq!(
                key.operation(&no_standby, "1"),
                Err(CueRefusal::NoStandby { list: 2 })
            );
        }
        assert_eq!(
            CueKey::Disarm.operation(&no_standby, ""),
            Ok(CueOperation::Disarm)
        );
        let mut unarmed = fixture_list();
        unarmed.state.armed = None;
        assert_eq!(
            CueKey::Disarm.operation(&unarmed, ""),
            Err(CueRefusal::NotArmed { list: 2 })
        );

        assert_eq!(
            CueKey::Go.cue_operation(&list, 2, ""),
            Ok(CueOperation::Go {
                cue: Some(2),
                targets: WireTargetBindings::default(),
            })
        );
        assert_eq!(
            CueKey::Arm.cue_operation(&list, 3, "2"),
            Ok(CueOperation::Arm {
                cue: Some(3),
                in_ms: 2_000,
                targets: WireTargetBindings::default(),
            })
        );
        assert_eq!(
            CueKey::ArmIn(250).cue_operation(&list, 1, ""),
            Ok(CueOperation::Arm {
                cue: Some(1),
                in_ms: 250,
                targets: WireTargetBindings::default(),
            })
        );
        assert_eq!(
            CueKey::Go.cue_operation(&list, 99, ""),
            Err(CueRefusal::UnknownCue { list: 2, cue: 99 })
        );
        for key in [
            CueKey::Previous,
            CueKey::Next,
            CueKey::Stop,
            CueKey::Reset,
            CueKey::Disarm,
        ] {
            assert_eq!(
                key.cue_operation(&list, 1, ""),
                Err(CueRefusal::KeyNotForCue)
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one key-permission matrix
    fn gate_key_intents_order_session_standby_chain_permissions_and_cues() {
        let view = fixture_view();
        let list = fixture_list();
        let scripts = fixture_scripts();
        let titles = fixture_titles();
        let clocks = fixture_clocks();
        let lists = [list.clone()];
        let ctx = context(&view, &lists, &scripts, &titles, &clocks);

        assert_eq!(
            available_gate().key_intent(ctx, &list, "1:00", CueKey::Go),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Go {
                    cue: None,
                    targets: WireTargetBindings::default(),
                },
            })
        );
        assert_eq!(
            available_gate().key_intent(ctx, &list, "1:00", CueKey::Previous),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Back,
            })
        );
        assert_eq!(
            available_gate().key_intent(ctx, &list, "1:00", CueKey::Next),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Skip,
            })
        );
        assert_eq!(
            available_gate().key_intent(ctx, &list, "1:00", CueKey::Stop),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Stop,
            })
        );
        assert_eq!(
            available_gate().key_intent(ctx, &list, "1:00", CueKey::Reset),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Reset,
            })
        );
        assert_eq!(
            available_gate().key_intent(ctx, &list, "1:00", CueKey::Arm),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Arm {
                    cue: None,
                    in_ms: 60_000,
                    targets: WireTargetBindings::default(),
                },
            })
        );
        assert_eq!(
            available_gate().key_intent(ctx, &list, "", CueKey::ArmIn(5_000)),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Arm {
                    cue: None,
                    in_ms: 5_000,
                    targets: WireTargetBindings::default(),
                },
            })
        );
        assert_eq!(
            available_gate().key_intent(ctx, &list, "", CueKey::Disarm),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Disarm,
            })
        );

        let no_standby = CueListStatus {
            state: CueRunStatus {
                standby: None,
                ..list.state.clone()
            },
            ..list.clone()
        };
        let no_standby_lists = [no_standby.clone()];
        let no_standby_ctx = context(&view, &no_standby_lists, &scripts, &titles, &clocks);
        assert_eq!(
            available_gate().key_intent(no_standby_ctx, &no_standby, "", CueKey::Go),
            Err(CueRefusal::NoStandby { list: 2 })
        );
        // The transition session gate is checked before the standby state.
        let no_transition = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                select_preview: true,
                transition: false,
                control_audio: true,
                edit_project: true,
            },
        );
        assert_eq!(
            no_transition.key_intent(no_standby_ctx, &no_standby, "", CueKey::Go),
            Err(CueRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
        assert_eq!(
            no_transition.key_intent(ctx, &list, "", CueKey::Go),
            Err(CueRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
        let ready_no_view = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        );
        assert_eq!(
            ready_no_view.key_intent(CueContext::empty(), &list, "", CueKey::Go),
            Err(CueRefusal::Session(Refusal::NotSynchronized))
        );

        let transition_only = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                select_preview: false,
                transition: true,
                control_audio: false,
                edit_project: false,
            },
        );
        assert_eq!(
            transition_only.key_intent(ctx, &list, "", CueKey::Go),
            Err(CueRefusal::ChainPreview)
        );
        let preview_only = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                select_preview: true,
                transition: true,
                control_audio: false,
                edit_project: false,
            },
        );
        assert_eq!(
            preview_only.key_intent(ctx, &list, "", CueKey::Go),
            Err(CueRefusal::ChainAudio)
        );
        let preview_audio = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                select_preview: true,
                transition: true,
                control_audio: true,
                edit_project: false,
            },
        );
        assert_eq!(
            preview_audio.key_intent(ctx, &list, "", CueKey::Go),
            Err(CueRefusal::ChainTitle)
        );
        assert_eq!(
            preview_audio.key_intent(ctx, &list, "", CueKey::Disarm),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Disarm,
            })
        );

        // A quiet cue after a non-following cue needs only transition.
        assert_eq!(
            transition_only.cue_key_intent(ctx, &list, 3, "", CueKey::Go),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Go {
                    cue: Some(3),
                    targets: WireTargetBindings::default(),
                },
            })
        );
        // Cue 2 edits a title and does not auto-follow.
        assert_eq!(
            preview_audio.cue_key_intent(ctx, &list, 2, "", CueKey::Go),
            Err(CueRefusal::ChainTitle)
        );
        assert_eq!(
            available_gate().cue_key_intent(ctx, &list, 2, "1:00", CueKey::Arm),
            Ok(CueIntent::Control {
                list: 2,
                operation: CueOperation::Arm {
                    cue: Some(2),
                    in_ms: 60_000,
                    targets: WireTargetBindings::default(),
                },
            })
        );
        assert_eq!(
            available_gate().cue_key_intent(ctx, &list, 2, "", CueKey::Previous),
            Err(CueRefusal::KeyNotForCue)
        );

        let script_chain = CueListStatus {
            id: 5,
            spec: CueListSpec {
                name: "Script".into(),
                cues: vec![cue(
                    1,
                    "Run",
                    false,
                    vec![WireCueAction::RunScript { script: 1 }],
                )],
            },
            state: CueRunStatus {
                standby: Some(1),
                ..CueRunStatus::default()
            },
        };
        let script_chains = [script_chain.clone()];
        let script_ctx = context(&view, &script_chains, &scripts, &titles, &clocks);
        assert_eq!(
            transition_only.key_intent(script_ctx, &script_chain, "", CueKey::Go),
            Err(CueRefusal::ChainPreview)
        );
        assert_eq!(
            preview_audio.key_intent(script_ctx, &script_chain, "", CueKey::Go),
            Ok(CueIntent::Control {
                list: 5,
                operation: CueOperation::Go {
                    cue: None,
                    targets: WireTargetBindings::default(),
                },
            })
        );

        let unknown = CueIntent::Control {
            list: 99,
            operation: CueOperation::Back,
        };
        assert_eq!(
            available_gate().resolve(ctx, unknown),
            Err(CueRefusal::UnknownList(99))
        );
        assert_eq!(
            available_gate().key_intent(ctx, &list, "", CueKey::ArmIn(0)),
            Err(CueRefusal::InvalidArmDelay)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one payload matrix over every control
    fn command_payloads_are_exact_for_every_control_and_validate_bindings() {
        let view = fixture_view();
        let list = fixture_list();
        let simple = cue_list(3, simple_spec());
        let scripts = fixture_scripts();
        let titles = fixture_titles();
        let clocks = fixture_clocks();
        let lists = [list.clone(), simple.clone()];
        let ctx = context(&view, &lists, &scripts, &titles, &clocks);
        let gate = available_gate();
        let selected = WireTargetBindings {
            selected: Some(WireInputId::from_domain(input(2))),
            ..WireTargetBindings::default()
        };
        let cases = [
            (
                CueOperation::Go {
                    cue: None,
                    targets: selected,
                },
                CommandPayload::CueControl {
                    list: 2,
                    operation: CueOperation::Go {
                        cue: None,
                        targets: selected,
                    },
                },
            ),
            (
                CueOperation::Standby { cue: 2 },
                CommandPayload::CueControl {
                    list: 2,
                    operation: CueOperation::Standby { cue: 2 },
                },
            ),
            (
                CueOperation::Back,
                CommandPayload::CueControl {
                    list: 2,
                    operation: CueOperation::Back,
                },
            ),
            (
                CueOperation::Skip,
                CommandPayload::CueControl {
                    list: 2,
                    operation: CueOperation::Skip,
                },
            ),
            (
                CueOperation::Stop,
                CommandPayload::CueControl {
                    list: 2,
                    operation: CueOperation::Stop,
                },
            ),
            (
                CueOperation::Reset,
                CommandPayload::CueControl {
                    list: 2,
                    operation: CueOperation::Reset,
                },
            ),
            (
                CueOperation::Arm {
                    cue: None,
                    in_ms: 1_500,
                    targets: selected,
                },
                CommandPayload::CueControl {
                    list: 2,
                    operation: CueOperation::Arm {
                        cue: None,
                        in_ms: 1_500,
                        targets: selected,
                    },
                },
            ),
            (
                CueOperation::Disarm,
                CommandPayload::CueControl {
                    list: 2,
                    operation: CueOperation::Disarm,
                },
            ),
        ];
        for (operation, expected) in cases {
            let intent = CueIntent::Control { list: 2, operation };
            assert_eq!(gate.resolve(ctx, intent.clone()), Ok(intent.clone()));
            assert_eq!(intent.command_payload(ctx), Ok(expected));
        }

        let stale_bindings = WireTargetBindings {
            selected: Some(WireInputId::from_domain(input(9))),
            ..WireTargetBindings::default()
        };
        let stale_go = CueIntent::Control {
            list: 2,
            operation: CueOperation::Go {
                cue: None,
                targets: stale_bindings,
            },
        };
        assert_eq!(
            stale_go.clone().command_payload(ctx),
            Err(CueRefusal::UnknownInput(input(9)))
        );
        assert_eq!(
            gate.resolve(ctx, stale_go),
            Err(CueRefusal::UnknownInput(input(9)))
        );
        for operation in [
            CueOperation::Arm {
                cue: None,
                in_ms: 0,
                targets: WireTargetBindings::default(),
            },
            CueOperation::Arm {
                cue: None,
                in_ms: MAX_CUE_ARM_MS,
                targets: WireTargetBindings::default(),
            },
        ] {
            let intent = CueIntent::Control { list: 2, operation };
            if matches!(operation, CueOperation::Arm { in_ms: 0, .. }) {
                assert_eq!(
                    intent.clone().command_payload(ctx),
                    Err(CueRefusal::InvalidArmDelay)
                );
                assert_eq!(gate.resolve(ctx, intent), Err(CueRefusal::InvalidArmDelay));
            } else {
                assert_eq!(gate.resolve(ctx, intent.clone()), Ok(intent));
            }
        }
        assert_eq!(
            CueIntent::Control {
                list: 0,
                operation: CueOperation::Reset,
            }
            .command_payload(ctx),
            Err(CueRefusal::InvalidListId)
        );
        assert_eq!(
            CueIntent::Control {
                list: 2,
                operation: CueOperation::Standby { cue: 99 },
            }
            .command_payload(ctx),
            Err(CueRefusal::UnknownCue { list: 2, cue: 99 })
        );
        assert_eq!(
            CueIntent::Control {
                list: 2,
                operation: CueOperation::Go {
                    cue: Some(99),
                    targets: WireTargetBindings::default(),
                },
            }
            .command_payload(ctx),
            Err(CueRefusal::UnknownCue { list: 2, cue: 99 })
        );
        let mut unarmed = fixture_list();
        unarmed.state.armed = None;
        let unarmed_lists = [unarmed.clone()];
        let unarmed_ctx = context(&view, &unarmed_lists, &scripts, &titles, &clocks);
        assert_eq!(
            CueIntent::Control {
                list: 2,
                operation: CueOperation::Disarm,
            }
            .command_payload(unarmed_ctx),
            Err(CueRefusal::NotArmed { list: 2 })
        );
        assert_eq!(
            gate.resolve(CueContext::empty(), CueIntent::Remove { list: 3 }),
            Err(CueRefusal::Session(Refusal::NotSynchronized))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one state-helper matrix
    fn state_helpers_classify_roles_allocate_ids_preview_and_pending() {
        let run = CueRunStatus {
            standby: Some(5),
            live: Some(3),
            pending: Some(CuePendingStatus {
                cue: 2,
                action: 1,
                due_frame: 10,
            }),
            played: vec![6],
            fault: Some(CueFaultStatus {
                cue: 1,
                action: 0,
                detail: FaultDetail {
                    reason: None,
                    message: "refused".into(),
                },
            }),
            armed: Some(CueArmedStatus {
                cue: 4,
                due_frame: 20,
                targets: None,
            }),
            targets: None,
        };
        assert_eq!(CueRole::of(&run, 1), CueRole::Fault);
        assert_eq!(CueRole::of(&run, 2), CueRole::Waiting);
        assert_eq!(CueRole::of(&run, 3), CueRole::Live);
        assert_eq!(CueRole::of(&run, 4), CueRole::Armed);
        assert_eq!(CueRole::of(&run, 5), CueRole::Standby);
        assert_eq!(CueRole::of(&run, 6), CueRole::Played);
        assert_eq!(CueRole::of(&run, 7), CueRole::Idle);
        let mut overlapped = run.clone();
        overlapped.pending = Some(CuePendingStatus {
            cue: 3,
            action: 1,
            due_frame: 10,
        });
        assert_eq!(CueRole::of(&overlapped, 3), CueRole::Waiting);
        overlapped.live = Some(4);
        assert_eq!(CueRole::of(&overlapped, 4), CueRole::Live);
        overlapped.armed = Some(CueArmedStatus {
            cue: 5,
            due_frame: 20,
            targets: Some(WireTargetBindings::default()),
        });
        assert_eq!(CueRole::of(&overlapped, 5), CueRole::Armed);

        assert_eq!(new_list_id(&[]), Some(1));
        let gap = [cue_list(1, simple_spec()), cue_list(3, simple_spec())];
        assert_eq!(new_list_id(&gap), Some(2));
        let full: Vec<CueListStatus> = (1..=MAX_CUE_LISTS as u64)
            .map(|id| cue_list(id, simple_spec()))
            .collect();
        assert_eq!(new_list_id(&full), None);
        assert_eq!(new_cue_id(&[]), 1);
        assert_eq!(
            new_cue_id(&[
                cue(1, "One", false, Vec::new()),
                cue(5, "Five", false, Vec::new())
            ]),
            6
        );

        let payloads = [
            CommandPayload::SetCueList {
                list: 2,
                spec: Box::new(simple_spec()),
                position: None,
            },
            CommandPayload::CueControl {
                list: 2,
                operation: CueOperation::Stop,
            },
            CommandPayload::RemoveCueList { list: 3 },
            CommandPayload::RunScript { script: 4 },
        ];
        let state = PendingCueState::from_payloads(&payloads);
        assert_eq!(state.pending_lists, vec![2, 3]);
        assert!(state.is_pending(2));
        assert!(state.is_pending(3));
        assert!(!state.is_pending(4));
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one draft sync matrix
    fn cue_draft_follows_echoes_reanchors_and_bounds_sent_history() {
        let base = cue_list(2, simple_spec());
        let mut draft = CueListDraft::new(&base);
        assert!(!draft.is_dirty());
        assert_eq!(draft.pending_sent(), 0);
        assert!(draft.commit().is_none());

        draft.spec.name = "First".into();
        assert!(draft.is_dirty());
        let first = draft.commit().unwrap();
        assert_eq!(
            first,
            CueIntent::Set {
                list: 2,
                spec: draft.spec.clone(),
            }
        );
        assert_eq!(draft.pending_sent(), 1);
        assert!(!draft.is_dirty());
        assert!(draft.commit().is_none());

        // Another edit stays drafted while the echo of the first lands.
        draft.spec.name = "Second".into();
        let echo = CueListStatus {
            spec: draft.sent[0].clone(),
            ..base.clone()
        };
        assert!(draft.sync(&echo, true));
        assert_eq!(draft.spec.name, "Second");
        assert_eq!(draft.pending_sent(), 0);
        assert!(draft.is_dirty());

        // A sent edit that resolves without an echo snaps back once no
        // command is pending.
        let mut unresolved = CueListDraft::new(&base);
        unresolved.spec.name = "Lost".into();
        let _ = unresolved.commit();
        assert!(unresolved.sync(&base, false));
        assert_eq!(unresolved.spec, base.spec);
        assert_eq!(unresolved.pending_sent(), 0);

        // A remote change that is not an echo re-anchors the draft.
        let remote = CueListStatus {
            spec: CueListSpec {
                name: "Remote".into(),
                cues: base.spec.cues.clone(),
            },
            ..base.clone()
        };
        let mut stale = CueListDraft::new(&base);
        stale.spec.name = "Mine".into();
        let _ = stale.commit();
        assert!(stale.sync(&remote, true));
        assert_eq!(stale.spec, remote.spec);
        assert_eq!(stale.pending_sent(), 0);

        // A different list re-anchors too.
        let other = cue_list(9, simple_spec());
        assert!(stale.sync(&other, false));
        assert_eq!(stale.list, 9);
        assert_eq!(stale.spec, other.spec);

        // Conflicting takes cannot be committed.
        let mut conflict = CueListDraft::new(&base);
        conflict.spec.cues[0]
            .actions
            .push(WireCueAction::PlaylistStart);
        conflict.spec.cues[0]
            .actions
            .push(WireCueAction::PlaylistStart);
        assert!(conflict.commit().is_none());

        // Sent history is bounded.
        let mut bounded = CueListDraft::new(&base);
        for index in 0..=MAX_CUE_DRAFT_HISTORY {
            bounded.spec.name = format!("Edit {index}");
            assert!(bounded.commit().is_some());
        }
        assert_eq!(bounded.pending_sent(), MAX_CUE_DRAFT_HISTORY);
    }

    #[test]
    fn coalescing_preserves_order_and_pending_queue_saturates_losslessly() {
        let spec = simple_spec();
        let go = CueIntent::Control {
            list: 2,
            operation: CueOperation::Go {
                cue: None,
                targets: WireTargetBindings::default(),
            },
        };
        for (mut tail, incoming) in [
            (
                CueIntent::Set {
                    list: 2,
                    spec: spec.clone(),
                },
                CueIntent::Set {
                    list: 2,
                    spec: spec.clone(),
                },
            ),
            (CueIntent::Remove { list: 2 }, CueIntent::Remove { list: 2 }),
            (go.clone(), go.clone()),
            (
                go.clone(),
                CueIntent::Control {
                    list: 2,
                    operation: CueOperation::Stop,
                },
            ),
        ] {
            assert_eq!(tail.list(), incoming.list());
            let before = tail.clone();
            assert!(!coalesce_adjacent(&mut tail, &incoming));
            assert_eq!(tail, before);
            assert!(tail.is_ordered());
            assert!(!tail.is_replaceable());
        }

        let mut queue = PendingQueue::new(2);
        assert_eq!(queue.push_with(go.clone(), coalesce_adjacent), Ok(()));
        assert_eq!(
            queue.push_with(CueIntent::Remove { list: 2 }, coalesce_adjacent),
            Ok(())
        );
        assert_eq!(
            queue.push_with(CueIntent::Remove { list: 2 }, coalesce_adjacent),
            Err(QueueFull)
        );
        assert_eq!(queue.len(), 2);
        assert_eq!(
            queue.drain().collect::<Vec<_>>(),
            vec![go, CueIntent::Remove { list: 2 }]
        );
    }

    #[test]
    fn deterministic_trace_produces_identical_refusals_and_payloads() {
        let trace = || {
            let view = fixture_view();
            let list = fixture_list();
            let scripts = fixture_scripts();
            let titles = fixture_titles();
            let clocks = fixture_clocks();
            let lists = [list.clone()];
            let ctx = context(&view, &lists, &scripts, &titles, &clocks);
            let gate = available_gate();
            let intents = vec![
                CueIntent::Set {
                    list: 4,
                    spec: simple_spec(),
                },
                CueIntent::Set {
                    list: 0,
                    spec: simple_spec(),
                },
                CueIntent::Remove { list: 99 },
                CueIntent::Control {
                    list: 2,
                    operation: CueOperation::Go {
                        cue: None,
                        targets: WireTargetBindings::default(),
                    },
                },
                CueIntent::Control {
                    list: 2,
                    operation: CueOperation::Go {
                        cue: Some(99),
                        targets: WireTargetBindings::default(),
                    },
                },
                CueIntent::Control {
                    list: 2,
                    operation: CueOperation::Arm {
                        cue: None,
                        in_ms: 0,
                        targets: WireTargetBindings::default(),
                    },
                },
                CueIntent::Control {
                    list: 2,
                    operation: CueOperation::Disarm,
                },
            ];
            let results: Vec<_> = intents
                .into_iter()
                .map(|intent| {
                    let resolved = gate.resolve(ctx, intent.clone());
                    let payload = resolved
                        .clone()
                        .and_then(|intent| intent.command_payload(ctx));
                    (resolved, payload)
                })
                .collect();
            results
        };
        let first = trace();
        let second = trace();
        assert_eq!(first, second);
        assert!(first[0].0.is_ok());
        assert_eq!(first[1].0, Err(CueRefusal::InvalidListId));
        assert_eq!(first[2].0, Err(CueRefusal::UnknownList(99)));
        assert!(first[3].0.is_ok());
        assert_eq!(first[4].0, Err(CueRefusal::UnknownCue { list: 2, cue: 99 }));
        assert_eq!(first[5].0, Err(CueRefusal::InvalidArmDelay));
        assert!(first[6].0.is_ok());
    }
    #[test]
    fn cue_blocks_follow_gates_pending_and_chain_permissions() {
        let list = fixture_list();
        let all = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        );
        assert_eq!(control_block(all), None);
        let no_transition = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                transition: false,
                ..SessionPermissions::all()
            },
        );
        assert_eq!(
            control_block(no_transition),
            Some(
                CueRefusal::Session(Refusal::PermissionDenied(ControlPermission::Transition))
                    .english()
            )
        );
        assert_eq!(edit_block(all, false), None);
        assert_eq!(
            edit_block(all, true),
            Some(CueRefusal::ProjectLocked.english())
        );
        let no_edit = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                edit_project: false,
                ..SessionPermissions::all()
            },
        );
        assert_eq!(
            edit_block(no_edit, false),
            Some(
                CueRefusal::Session(Refusal::PermissionDenied(ControlPermission::EditProject))
                    .english()
            )
        );
        let mut pending = list.clone();
        pending.state.pending = Some(CuePendingStatus {
            cue: 2,
            action: 1,
            due_frame: 10,
        });
        assert_eq!(
            list_edit_block(all, false, &pending),
            Some(CueRefusal::Running { list: 2, cue: 2 }.english())
        );
        assert_eq!(list_edit_block(all, false, &list), None);

        let scripts = fixture_scripts();
        assert_eq!(
            chain_block(SessionPermissions::none(), &scripts, &list, 1),
            Some(CueRefusal::ChainPreview.english())
        );
        let preview_only = SessionPermissions {
            select_preview: true,
            ..SessionPermissions::none()
        };
        assert_eq!(
            chain_block(preview_only, &scripts, &list, 1),
            Some(CueRefusal::ChainAudio.english())
        );
        let audio = SessionPermissions {
            control_audio: true,
            ..preview_only
        };
        assert_eq!(
            chain_block(audio, &scripts, &list, 1),
            Some(CueRefusal::ChainTitle.english())
        );
        assert_eq!(
            chain_block(SessionPermissions::all(), &scripts, &list, 1),
            None
        );
        assert_eq!(
            chain_block(SessionPermissions::all(), &scripts, &list, 99),
            None,
            "an unknown cue has no chain to check here"
        );
    }

    #[test]
    fn go_and_remove_blocks_follow_standby_chain_and_armed_state() {
        let list = fixture_list();
        let scripts = fixture_scripts();
        let all_permissions = SessionPermissions::all();
        assert_eq!(go_key_list(all_permissions, &scripts, &list), Some(2));
        assert_eq!(
            go_key_list(SessionPermissions::none(), &scripts, &list),
            None
        );
        let operation = CueKey::Go.operation(&list, "").unwrap();
        assert_eq!(
            go_intent(&list, None),
            Ok(CueIntent::Control { list: 2, operation })
        );
        assert_eq!(go_intent(&list, Some("blocked")), Err("blocked"));
        let mut no_standby = list.clone();
        no_standby.state.standby = None;
        assert_eq!(
            go_intent(&no_standby, None),
            Err(Msg::CueReasonNoStandby.en())
        );
        assert_eq!(go_key_list(all_permissions, &scripts, &no_standby), None);
        assert_eq!(
            cue_remove_block(&list, 1, None),
            Some(CueRefusal::Armed { list: 2, cue: 1 }.english())
        );
        assert_eq!(cue_remove_block(&list, 2, None), None);
        assert_eq!(cue_remove_block(&list, 1, Some("edit")), Some("edit"));
    }
}
