//! Pure project script workflow state.
//!
//! This module owns the toolkit-free script edit, run and stop intents,
//! session gates, typed refusals, availability, exact protocol payload
//! mapping, validation, bounded draft/run/pending/preview helpers and
//! coalescing policy shared by the current egui shell and the upcoming Rune
//! shell. It never reads a window, draws a widget or dispatches a command:
//! callers reduce one replicated [`ClientView`] plus the optional script,
//! cue-list, shortcut and active-run tables through a [`ScriptContext`],
//! resolve an accepted [`ScriptIntent`] through [`ScriptGate`], and convert
//! it into its exact protocol payload.
//!
//! Session gating reuses [`ControlGate`], [`ControlPermission`], [`Refusal`],
//! [`SessionPermissions`] and [`StudioConnectionStatus`] from
//! [`crate::switching`]. Script edits (`Set`/`Remove`) need `edit_project` and
//! honour the project padlock; runs and stops need `transition`. A run also
//! conservatively needs the permission of every verb its source holds in any
//! branch (Preview, audio, title text/number), reported in the order Preview,
//! audio, title. A source withheld from the session cannot be inspected and
//! leaves those classes to the authority.
//!
//! Every script intent is an ordered command or project edit: `script_set`
//! and `script_remove` are undoable project steps, while `script_run` and
//! `script_stop` are journaled operator controls. The worker has no
//! coalescing arm for `StudioIntent::Script`, so adjacent script intents are
//! never merged; the policy lives here so both renderers and the worker queue
//! agree.

use fm_protocol::{
    CommandPayload, CueListStatus, MAX_SCRIPT_RUNS, MAX_SCRIPTS, ScriptRunStatus, ScriptSpec,
    ScriptStatus, ShortcutStatus, WireCueAction, WireShortcutAction, script_name_is_valid,
    script_source_is_valid,
};

use crate::i18n::{Locale, Msg};
use crate::scripts::{ScriptCheck, ScriptVerb, check_script_syntax, script_verbs, script_waits};
use crate::switching::{
    ControlGate, ControlPermission, Refusal, SessionPermissions, StudioConnectionStatus,
};
use crate::{ClientView, ProjectState};

/// Optional replicated tables layered over one [`ClientView`].
///
/// The view carries the project padlock. The optional tables come from
/// [`ProjectState`] or a test fixture; when one is absent its validation is
/// skipped so a worker holding only a view can still validate structural
/// bounds.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScriptContext<'a> {
    pub view: Option<&'a ClientView>,
    pub scripts: Option<&'a [ScriptStatus]>,
    pub cue_lists: Option<&'a [CueListStatus]>,
    pub shortcuts: Option<&'a [ShortcutStatus]>,
    /// Active/faulted runs as `(script, status)` pairs, matching
    /// [`ProjectState::active_script_runs`].
    pub runs: Option<&'a [(u64, ScriptRunStatus)]>,
}

impl<'a> ScriptContext<'a> {
    /// An empty context: only structural bounds validate.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            view: None,
            scripts: None,
            cue_lists: None,
            shortcuts: None,
            runs: None,
        }
    }

    /// A context carrying only a synchronized view.
    #[must_use]
    pub const fn from_view(view: &'a ClientView) -> Self {
        Self {
            view: Some(view),
            scripts: None,
            cue_lists: None,
            shortcuts: None,
            runs: None,
        }
    }

    /// A context carrying the view and the project's scripts, cue lists and
    /// shortcuts. Active runs stay unattached; add them with
    /// [`Self::with_runs`].
    #[must_use]
    pub fn from_project(view: Option<&'a ClientView>, state: &'a ProjectState) -> Self {
        Self {
            view,
            scripts: Some(state.scripts()),
            cue_lists: Some(state.cue_lists()),
            shortcuts: Some(state.shortcuts()),
            runs: None,
        }
    }

    /// Attaches the synchronized view and its padlock.
    #[must_use]
    pub const fn with_view(mut self, view: &'a ClientView) -> Self {
        self.view = Some(view);
        self
    }

    /// Attaches the replicated scripts.
    #[must_use]
    pub const fn with_scripts(mut self, scripts: &'a [ScriptStatus]) -> Self {
        self.scripts = Some(scripts);
        self
    }

    /// Attaches the replicated cue lists.
    #[must_use]
    pub const fn with_cue_lists(mut self, cue_lists: &'a [CueListStatus]) -> Self {
        self.cue_lists = Some(cue_lists);
        self
    }

    /// Attaches the replicated shortcuts.
    #[must_use]
    pub const fn with_shortcuts(mut self, shortcuts: &'a [ShortcutStatus]) -> Self {
        self.shortcuts = Some(shortcuts);
        self
    }

    /// Attaches the active/faulted script runs.
    #[must_use]
    pub const fn with_runs(mut self, runs: &'a [(u64, ScriptRunStatus)]) -> Self {
        self.runs = Some(runs);
        self
    }
}

/// Session gates for script workflow controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScriptGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub permissions: SessionPermissions,
}

impl ScriptGate {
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
    /// transition in-flight state that script commands do not depend on.
    #[must_use]
    pub const fn from_control(gate: ControlGate) -> Self {
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            permissions: gate.permissions,
        }
    }

    /// The shared switching gate this adapter represents; script commands
    /// ignore manual and timed transition in-flight state.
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
    pub fn intent_refusal(self, intent: &ScriptIntent) -> Option<Refusal> {
        self.permission_refusal(intent.permission())
    }

    /// The script workflow controls currently available.
    #[must_use]
    pub const fn availability(self) -> ScriptAvailability {
        ScriptAvailability {
            control: self
                .permission_refusal(ControlPermission::Transition)
                .is_none(),
            edit: self
                .permission_refusal(ControlPermission::EditProject)
                .is_none(),
        }
    }

    /// Resolves one script intent against session gates, the project
    /// padlock, the replicated view and the context's script, cue-list,
    /// shortcut and active-run tables.
    ///
    /// The refusal order is deterministic: session connection/view/permission
    /// gates first, the project padlock for edits, extra verb permissions for
    /// a run, then state, structural and stale-reference validation.
    ///
    /// # Errors
    ///
    /// Returns the session, padlock, script permission, stale-script,
    /// running, syntax, limit or stop-selection refusal that blocks the
    /// intent.
    pub fn resolve(
        self,
        context: ScriptContext<'_>,
        intent: ScriptIntent,
    ) -> Result<ScriptIntent, ScriptRefusal> {
        if let Some(refusal) = self.intent_refusal(&intent) {
            return Err(ScriptRefusal::Session(refusal));
        }
        let view = context
            .view
            .ok_or(ScriptRefusal::Session(Refusal::NotSynchronized))?;
        if intent.is_edit() && view.edit_locks.project {
            return Err(ScriptRefusal::ProjectLocked);
        }
        if let ScriptIntent::Run { script } = &intent
            && let Some(scripts) = context.scripts
            && let Some(status) = scripts.iter().find(|candidate| candidate.id == *script)
            && !status.source_hidden
        {
            let permissions = ScriptSourcePermissions::of_source(&status.spec.source);
            if let Some(missing) = permissions.first_missing(self.permissions) {
                return Err(ScriptRefusal::Session(Refusal::PermissionDenied(missing)));
            }
        }
        validate_command(context, &intent)?;
        Ok(intent)
    }

    /// Resolves one script intent while checking a caller's editor draft for
    /// a `Run`: a script still missing from the project is `NotSaved`, and a
    /// dirty draft is `Unsaved`. Other intents behave as [`Self::resolve`].
    ///
    /// # Errors
    ///
    /// Returns the same refusals as [`Self::resolve`], plus
    /// [`ScriptRefusal::NotSaved`] or [`ScriptRefusal::Unsaved`].
    pub fn resolve_with_draft(
        self,
        context: ScriptContext<'_>,
        draft: Option<&ScriptDraft>,
        intent: ScriptIntent,
    ) -> Result<ScriptIntent, ScriptRefusal> {
        if let ScriptIntent::Run { script } = &intent
            && let Some(draft) = draft
            && draft.script == *script
        {
            if let Some(refusal) = self.intent_refusal(&intent) {
                return Err(ScriptRefusal::Session(refusal));
            }
            context
                .view
                .ok_or(ScriptRefusal::Session(Refusal::NotSynchronized))?;
            let saved = context.scripts.map_or(draft.loaded.is_some(), |scripts| {
                scripts.iter().any(|status| status.id == *script)
            });
            if !saved {
                return Err(ScriptRefusal::NotSaved);
            }
            if draft.is_dirty() {
                return Err(ScriptRefusal::Unsaved);
            }
        }
        self.resolve(context, intent)
    }
}

/// Resolves one script workflow intent against `gate` and `context`,
/// checking `draft` for a run's saved/unchanged state.
///
/// # Errors
///
/// Returns the session, permission, padlock, state or draft refusal that
/// blocks `intent`.
pub fn resolve_script_intent(
    gate: ScriptGate,
    context: ScriptContext<'_>,
    draft: Option<&ScriptDraft>,
    intent: ScriptIntent,
) -> Result<ScriptIntent, ScriptRefusal> {
    match draft {
        Some(draft) => gate.resolve_with_draft(context, Some(draft), intent),
        None => gate.resolve(context, intent),
    }
}

/// Why the draft cannot be saved, if it cannot: the gate's refusal (except
/// an unchanged invalid draft, which is still `Unchanged` when not dirty).
#[must_use]
pub fn save_block(
    gate: ScriptGate,
    context: ScriptContext<'_>,
    script: u64,
    name: &str,
    source: &str,
    dirty: bool,
) -> Option<&'static str> {
    let intent = ScriptIntent::Set {
        script,
        name: name.to_owned(),
        source: source.to_owned(),
    };
    match resolve_script_intent(gate, context, None, intent) {
        Ok(_) if !dirty => Some(ScriptRefusal::Unchanged.english()),
        Ok(_) => None,
        Err(refusal) => {
            if !dirty
                && matches!(
                    refusal,
                    ScriptRefusal::InvalidName
                        | ScriptRefusal::InvalidSource
                        | ScriptRefusal::WaitsInUse(_)
                        | ScriptRefusal::TooManyScripts
                )
            {
                Some(ScriptRefusal::Unchanged.english())
            } else {
                Some(refusal.english())
            }
        }
    }
}

/// Why script `script` cannot be deleted, if it cannot: the edit gate, then
/// a script not in the project yet, a run of it paused at a wait, a cue list
/// that runs it (`run_by_cue` covers contexts without cue lists), or a
/// shared-cue-action run.
#[must_use]
pub fn remove_block(
    gate: ScriptGate,
    context: ScriptContext<'_>,
    script: u64,
    saved: bool,
    run_by_cue: bool,
) -> Option<&'static str> {
    match resolve_script_intent(gate, context, None, ScriptIntent::Remove { script }) {
        // The model checks cue use from the replicated context; keep the
        // direct scan as a fallback for contexts without cue lists.
        Ok(_) if saved && run_by_cue => Some(ScriptRefusal::RunByCue(script).english()),
        Ok(_) => (!saved).then_some(ScriptRefusal::NotSaved.english()),
        Err(refusal) => match refusal {
            ScriptRefusal::Session(_) | ScriptRefusal::ProjectLocked => Some(refusal.english()),
            _ if !saved => Some(ScriptRefusal::NotSaved.english()),
            _ => Some(refusal.english()),
        },
    }
}

/// Why script `script` cannot run, if it cannot: the session's transition
/// gate, then a script not in the project yet, unsaved edits, the
/// permissions of every action verb in the source, a syntax error, a run of
/// this script already paused at a wait, or (for a script that waits) every
/// run slot taken (Protocol 2.69). Runs of other scripts may be paused
/// meanwhile.
#[must_use]
pub fn run_block(
    gate: ScriptGate,
    table: &ScriptRunTable,
    permissions: SessionPermissions,
    script: u64,
    saved: bool,
    dirty: bool,
    source: &str,
) -> Option<&'static str> {
    if let Some(reason) = gate
        .permission_refusal(ControlPermission::Transition)
        .map(Refusal::english)
    {
        return Some(reason);
    }
    if !saved {
        return Some(ScriptRefusal::NotSaved.english());
    }
    if dirty {
        return Some(ScriptRefusal::Unsaved.english());
    }
    let preview = ScriptSourcePreview::of(source);
    if let Some(permission) = preview.permissions.first_missing(permissions) {
        return Some(ScriptRefusal::Session(Refusal::PermissionDenied(permission)).english());
    }
    let syntax = if preview.source_valid {
        preview.syntax
    } else {
        check_script_syntax(source)
    };
    if let Some(check) = syntax {
        let refusal = ScriptRefusal::Syntax {
            line: check.at.line,
            column: check.at.column,
        };
        return Some(refusal.english());
    }
    if matches!(table.status(script), ScriptRunStatus::Waiting { .. }) {
        return Some(ScriptRefusal::ScriptRunning(script).english());
    }
    let waits = if preview.source_valid {
        preview.waits
    } else {
        script_waits(source)
    };
    if waits && table.waiting_count() >= MAX_SCRIPT_RUNS {
        return Some(ScriptRefusal::RunLimit.english());
    }
    None
}

/// Session-level script workflow availability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScriptAvailability {
    /// Connection, view and `transition` permission are available.
    pub control: bool,
    /// Connection, view and `edit_project` permission are available.
    pub edit: bool,
}

/// Why a script workflow control, intent or payload is unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScriptRefusal {
    /// Connection, synchronization or permission gate from the shared
    /// switching gate.
    Session(Refusal),
    /// Project-wide edits are refused while the project padlock is engaged.
    ProjectLocked,
    /// Script identifier zero is invalid.
    InvalidScriptId,
    /// The addressed script is not in the replicated scripts.
    UnknownScript(u64),
    /// A source-withheld script cannot be edited by this session.
    SourceHidden(u64),
    /// A run was requested for a script not saved in the project yet.
    NotSaved,
    /// A run was requested while the editor draft has unsaved edits.
    Unsaved,
    /// The edit is unchanged from the replicated script.
    Unchanged,
    /// The script name is blank, too long or contains a control character.
    InvalidName,
    /// The source exceeds its byte bound or holds invalid control characters.
    InvalidSource,
    /// The project already holds the maximum number of scripts.
    TooManyScripts,
    /// The script has a waiting (or queued) run.
    ScriptRunning(u64),
    /// A cue list runs the script and must stop naming it before removal.
    RunByCue(u64),
    /// The script now waits, which a cue or shortcut cue-action runs inline.
    WaitsInUse(u64),
    /// The source has a syntax error at this 1-based line and column.
    Syntax { line: u32, column: u32 },
    /// [`MAX_SCRIPT_RUNS`] script runs already wait; stop one first.
    RunLimit,
    /// A stop selection is empty/malformed, zero, repeated or not ascending.
    InvalidStopRuns,
    /// A stop selection names a run that neither waits nor faulted.
    UnknownRun(u64),
    /// A stop-all names no waiting or faulted run.
    NoActiveRuns,
}

impl ScriptRefusal {
    /// The typed message key for this refusal.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::Session(refusal) => refusal.message(),
            Self::ProjectLocked => Msg::ReasonProjectLocked,
            Self::NotSaved => Msg::ScriptReasonNotSaved,
            Self::Unsaved => Msg::ScriptReasonUnsaved,
            Self::Unchanged => Msg::ScriptReasonUnchanged,
            Self::InvalidName => Msg::ScriptReasonName,
            Self::InvalidSource => Msg::ScriptReasonTooLong,
            Self::TooManyScripts => Msg::ScriptReasonLimit,
            Self::ScriptRunning(_) => Msg::ScriptReasonThisRunning,
            Self::RunByCue(_) => Msg::ScriptReasonRunByCue,
            Self::Syntax { .. } => Msg::ScriptReasonSyntax,
            Self::RunLimit => Msg::ScriptReasonRunLimit,
            Self::InvalidScriptId
            | Self::UnknownScript(_)
            | Self::SourceHidden(_)
            | Self::WaitsInUse(_)
            | Self::InvalidStopRuns
            | Self::UnknownRun(_)
            | Self::NoActiveRuns => Msg::ReasonStateDisallows,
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

impl From<Refusal> for ScriptRefusal {
    fn from(refusal: Refusal) -> Self {
        Self::Session(refusal)
    }
}

impl core::fmt::Display for ScriptRefusal {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str((*self).english())
    }
}

impl std::error::Error for ScriptRefusal {}

/// One mutating script workflow command kind.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ScriptCommandKind {
    Set,
    Remove,
    Run,
    Stop,
}

/// A toolkit-free project script intent or action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScriptIntent {
    /// Creates or replaces one script (`script_set`): an undoable project
    /// edit.
    Set {
        script: u64,
        name: String,
        source: String,
    },
    /// Deletes one script (`script_remove`): an undoable project edit.
    Remove { script: u64 },
    /// Runs one saved script (`script_run`): a journaled operator control.
    Run { script: u64 },
    /// Stops the runs in `runs` paused at a wait, or clears their failed
    /// runs' reports; with no run, stops every run and clears every report
    /// (`script_stop`).
    Stop { runs: Vec<u64> },
}

impl ScriptIntent {
    /// The script this intent names, for edits and runs.
    #[must_use]
    pub const fn script_id(&self) -> Option<u64> {
        match self {
            Self::Set { script, .. } | Self::Remove { script } | Self::Run { script } => {
                Some(*script)
            }
            Self::Stop { .. } => None,
        }
    }

    /// The session permission this intent needs beyond a run's action
    /// permissions.
    #[must_use]
    pub const fn permission(&self) -> ControlPermission {
        match self {
            Self::Set { .. } | Self::Remove { .. } => ControlPermission::EditProject,
            Self::Run { .. } | Self::Stop { .. } => ControlPermission::Transition,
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
    /// edit, run and stop is observable in command order).
    #[must_use]
    pub const fn is_replaceable(&self) -> bool {
        false
    }

    /// The command kind this intent carries.
    #[must_use]
    pub const fn command_kind(&self) -> ScriptCommandKind {
        match self {
            Self::Set { .. } => ScriptCommandKind::Set,
            Self::Remove { .. } => ScriptCommandKind::Remove,
            Self::Run { .. } => ScriptCommandKind::Run,
            Self::Stop { .. } => ScriptCommandKind::Stop,
        }
    }

    /// The exact protocol payload for this intent, validating structural
    /// bounds, script state, cue/shortcut usage and active runs the context
    /// carries.
    ///
    /// # Errors
    ///
    /// Returns the invalid-name/source, unknown/stale, running, syntax,
    /// limit, cue-use or stop-selection refusal that blocks payload
    /// resolution.
    pub fn command_payload(
        self,
        context: ScriptContext<'_>,
    ) -> Result<CommandPayload, ScriptRefusal> {
        validate_command(context, &self)?;
        Ok(match self {
            Self::Set {
                script,
                name,
                source,
            } => CommandPayload::SetScript {
                script,
                spec: Box::new(ScriptSpec { name, source }),
                position: None,
            },
            Self::Remove { script } => CommandPayload::RemoveScript { script },
            Self::Run { script } => CommandPayload::RunScript { script },
            Self::Stop { runs } => CommandPayload::StopScript { runs },
        })
    }
}

/// The extra session permissions a script source's verbs need beyond
/// `transition`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent capability flags
pub struct ScriptSourcePermissions {
    pub select_preview: bool,
    pub control_audio: bool,
    pub edit_project: bool,
}

impl ScriptSourcePermissions {
    /// No extra permission is needed.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            select_preview: false,
            control_audio: false,
            edit_project: false,
        }
    }

    /// The permissions every verb in `verbs` needs.
    #[must_use]
    pub fn of_verbs(verbs: &[ScriptVerb]) -> Self {
        let mut permissions = Self::none();
        for verb in verbs {
            match verb_permission(*verb) {
                Some(ControlPermission::SelectPreview) => permissions.select_preview = true,
                Some(ControlPermission::ControlAudio) => permissions.control_audio = true,
                Some(ControlPermission::EditProject) => permissions.edit_project = true,
                Some(ControlPermission::Transition) | None => {}
            }
        }
        permissions
    }

    /// The permissions every verb `source` holds in any branch needs; empty
    /// for a source that does not parse.
    #[must_use]
    pub fn of_source(source: &str) -> Self {
        Self::of_verbs(&script_verbs(source))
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

/// The permission a script verb needs beyond the `transition` class, if
/// any.
#[must_use]
pub const fn verb_permission(verb: ScriptVerb) -> Option<ControlPermission> {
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

/// A bounded, toolkit-free preview of one script source: byte length, wire
/// validity, first syntax error, wait presence, verbs and their extra
/// permissions. Sources outside the wire bounds are not parsed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScriptSourcePreview {
    pub bytes: usize,
    pub source_valid: bool,
    pub syntax: Option<ScriptCheck>,
    pub waits: bool,
    pub verbs: Vec<ScriptVerb>,
    pub permissions: ScriptSourcePermissions,
}

impl ScriptSourcePreview {
    /// Builds the preview of `source`; parsing is skipped when the source
    /// falls outside the protocol bounds.
    #[must_use]
    pub fn of(source: &str) -> Self {
        let bytes = source.len();
        let source_valid = script_source_is_valid(source);
        let (syntax, waits, verbs) = if source_valid {
            (
                check_script_syntax(source),
                script_waits(source),
                script_verbs(source),
            )
        } else {
            (None, false, Vec::new())
        };
        let permissions = ScriptSourcePermissions::of_verbs(&verbs);
        Self {
            bytes,
            source_valid,
            syntax,
            waits,
            verbs,
            permissions,
        }
    }
}

/// A working copy of one script that follows its replicated definition while
/// it is unchanged and keeps the operator's edits otherwise.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScriptDraft {
    pub script: u64,
    pub name: String,
    pub source: String,
    loaded: Option<(String, String)>,
}

impl ScriptDraft {
    /// Starts a new, empty unsaved draft under `script`.
    #[must_use]
    pub const fn new(script: u64) -> Self {
        Self {
            script,
            name: String::new(),
            source: String::new(),
            loaded: None,
        }
    }

    /// Starts a draft loaded from the replicated `status`.
    #[must_use]
    pub fn from_status(status: &ScriptStatus) -> Self {
        Self {
            script: status.id,
            name: status.spec.name.clone(),
            source: status.spec.source.clone(),
            loaded: Some((status.spec.name.clone(), status.spec.source.clone())),
        }
    }

    /// Whether the draft differs from the spec it was loaded from; a new
    /// unsaved draft is always dirty.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        match &self.loaded {
            None => true,
            Some((name, source)) => name != &self.name || source != &self.source,
        }
    }

    /// Whether a script with this draft's identifier exists in `scripts`.
    #[must_use]
    pub fn is_saved(&self, scripts: &[ScriptStatus]) -> bool {
        scripts.iter().any(|status| status.id == self.script)
    }

    /// The preview of the draft's current source.
    #[must_use]
    pub fn preview(&self) -> ScriptSourcePreview {
        ScriptSourcePreview::of(&self.source)
    }

    /// The save intent carrying the draft's current name and source.
    #[must_use]
    pub fn set_intent(&self) -> ScriptIntent {
        ScriptIntent::Set {
            script: self.script,
            name: self.name.clone(),
            source: self.source.clone(),
        }
    }

    /// Keeps the draft in step with the replicated `status`: a clean draft
    /// follows it, and a draft that now matches it (a saved edit's echo or a
    /// revert) becomes loaded from it. A dirty draft keeps its edits. Returns
    /// whether the draft changed.
    pub fn follow(&mut self, status: &ScriptStatus) -> bool {
        if status.id != self.script {
            return false;
        }
        let replicated = (status.spec.name.as_str(), status.spec.source.as_str());
        if self.loaded.as_ref().is_some_and(|(name, source)| {
            name.as_str() == replicated.0 && source.as_str() == replicated.1
        }) {
            return false;
        }
        if self.name.as_str() == replicated.0 && self.source.as_str() == replicated.1 {
            self.loaded = Some((status.spec.name.clone(), status.spec.source.clone()));
            return true;
        }
        if self.loaded.is_some() && !self.is_dirty() {
            self.name.clone_from(&status.spec.name);
            self.source.clone_from(&status.spec.source);
            self.loaded = Some((status.spec.name.clone(), status.spec.source.clone()));
            return true;
        }
        false
    }
}

fn status_run_id(status: &ScriptRunStatus) -> Option<u64> {
    match status {
        ScriptRunStatus::Idle => None,
        ScriptRunStatus::Waiting { run, .. } | ScriptRunStatus::Faulted { run, .. } => Some(*run),
    }
}

/// Observed active and faulted script runs keyed by script, for context
/// validation and bounded renderer state.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScriptRunTable {
    entries: Vec<(u64, ScriptRunStatus)>,
}

impl ScriptRunTable {
    /// An empty table: every script is idle.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Copies every active/faulted run from `state`.
    #[must_use]
    pub fn from_project(state: &ProjectState) -> Self {
        let mut table = Self::new();
        for (script, status) in state.active_script_runs() {
            table.observe(script, status);
        }
        table
    }

    /// Builds the table from `(script, status)` pairs; idle entries are
    /// ignored.
    #[must_use]
    pub fn from_entries(entries: impl IntoIterator<Item = (u64, ScriptRunStatus)>) -> Self {
        let mut table = Self::new();
        for (script, status) in entries {
            table.observe(script, status);
        }
        table
    }

    /// Records `status` for `script`; idle removes the entry.
    pub fn observe(&mut self, script: u64, status: ScriptRunStatus) {
        if matches!(status, ScriptRunStatus::Idle) {
            self.entries.retain(|(found, _)| *found != script);
            return;
        }
        if let Some(entry) = self.entries.iter_mut().find(|(found, _)| *found == script) {
            entry.1 = status;
        } else {
            self.entries.push((script, status));
            self.entries.sort_by_key(|(found, _)| *found);
        }
    }

    /// Script `script`'s run state, or idle when absent.
    #[must_use]
    pub fn status(&self, script: u64) -> ScriptRunStatus {
        self.entries
            .iter()
            .find(|(found, _)| *found == script)
            .map(|(_, status)| ScriptRunStatus::clone(status))
            .unwrap_or_default()
    }

    /// Every waiting or faulted run in run order.
    #[must_use]
    pub fn active_runs(&self) -> Vec<(u64, ScriptRunStatus)> {
        let mut runs: Vec<(u64, ScriptRunStatus)> = self
            .entries
            .iter()
            .filter(|(_, status)| !matches!(status, ScriptRunStatus::Idle))
            .cloned()
            .collect();
        runs.sort_by_key(|(_, status)| status_run_id(status));
        runs
    }

    /// How many runs are paused at a wait.
    #[must_use]
    pub fn waiting_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|(_, status)| matches!(status, ScriptRunStatus::Waiting { .. }))
            .count()
    }

    /// Whether `run` currently waits or faulted.
    #[must_use]
    pub fn contains_run(&self, run: u64) -> bool {
        self.entries
            .iter()
            .any(|(_, status)| status_run_id(status) == Some(run))
    }

    /// The script owning active or faulted run `run`.
    #[must_use]
    pub fn run_script(&self, run: u64) -> Option<u64> {
        self.entries
            .iter()
            .find(|(_, status)| status_run_id(status) == Some(run))
            .map(|(script, _)| *script)
    }

    /// The table as context pairs.
    #[must_use]
    pub fn as_slice(&self) -> &[(u64, ScriptRunStatus)] {
        &self.entries
    }
}

/// Unresolved script command targets observed from the pending command queue.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScriptPendingState {
    /// Scripts with an unresolved edit or run, in first-pending order without
    /// duplicates.
    pub pending_scripts: Vec<u64>,
    /// Run ids with an unresolved stop, in first-pending order without
    /// duplicates.
    pub pending_run_stops: Vec<u64>,
    /// Whether an unresolved stop-all (`script_stop` with no run ids) exists.
    pub stop_all_pending: bool,
}

impl ScriptPendingState {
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
            CommandPayload::SetScript { script, .. }
            | CommandPayload::RemoveScript { script }
            | CommandPayload::RunScript { script } => {
                if !self.pending_scripts.contains(script) {
                    self.pending_scripts.push(*script);
                }
            }
            CommandPayload::StopScript { runs } if runs.is_empty() => {
                self.stop_all_pending = true;
            }
            CommandPayload::StopScript { runs } => {
                for run in runs {
                    if !self.pending_run_stops.contains(run) {
                        self.pending_run_stops.push(*run);
                    }
                }
            }
            _ => {}
        }
    }

    /// Whether an unresolved edit or run names `script`.
    #[must_use]
    pub fn is_script_pending(&self, script: u64) -> bool {
        self.pending_scripts.contains(&script)
    }

    /// Whether an unresolved stop names `run`.
    #[must_use]
    pub fn is_run_stop_pending(&self, run: u64) -> bool {
        self.pending_run_stops.contains(&run)
    }
}

fn script_is_run_by_cue(cue_lists: &[CueListStatus], script: u64) -> bool {
    cue_lists.iter().any(|list| {
        list.spec.cues.iter().flat_map(|cue| &cue.actions).any(
            |action| matches!(action, WireCueAction::RunScript { script: run } if *run == script),
        )
    })
}

fn script_is_run_inline_by_shortcut(shortcuts: &[ShortcutStatus], script: u64) -> bool {
    shortcuts.iter().any(|shortcut| {
        matches!(
            &shortcut.spec.action,
            WireShortcutAction::Actions(actions)
                if actions.iter().any(|action| matches!(
                    action,
                    WireCueAction::RunScript { script: run } if *run == script
                ))
        )
    })
}

fn script_is_running(context: ScriptContext<'_>, script: u64) -> bool {
    context.runs.is_some_and(|runs| {
        runs.iter().any(|(found, status)| {
            *found == script && matches!(status, ScriptRunStatus::Waiting { .. })
        })
    })
}

fn waiting_runs(context: ScriptContext<'_>) -> Option<usize> {
    context.runs.map(|runs| {
        runs.iter()
            .filter(|(_, status)| matches!(status, ScriptRunStatus::Waiting { .. }))
            .count()
    })
}

fn validate_stop_runs(runs: &[u64]) -> Result<(), ScriptRefusal> {
    if runs.is_empty() {
        return Ok(());
    }
    if runs.len() > MAX_SCRIPT_RUNS
        || runs[0] == 0
        || runs.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err(ScriptRefusal::InvalidStopRuns);
    }
    Ok(())
}

fn validate_set(
    context: ScriptContext<'_>,
    script: u64,
    name: &str,
    source: &str,
) -> Result<(), ScriptRefusal> {
    if script == 0 {
        return Err(ScriptRefusal::InvalidScriptId);
    }
    let existing = context
        .scripts
        .and_then(|scripts| scripts.iter().find(|candidate| candidate.id == script));
    if let Some(existing) = existing
        && existing.source_hidden
    {
        return Err(ScriptRefusal::SourceHidden(script));
    }
    if script_is_running(context, script) {
        return Err(ScriptRefusal::ScriptRunning(script));
    }
    if let Some(existing) = existing
        && existing.spec.name.as_str() == name
        && existing.spec.source.as_str() == source
    {
        return Err(ScriptRefusal::Unchanged);
    }
    if !script_name_is_valid(name) {
        return Err(ScriptRefusal::InvalidName);
    }
    if !script_source_is_valid(source) {
        return Err(ScriptRefusal::InvalidSource);
    }
    if script_waits(source)
        && (context
            .cue_lists
            .is_some_and(|cue_lists| script_is_run_by_cue(cue_lists, script))
            || context
                .shortcuts
                .is_some_and(|shortcuts| script_is_run_inline_by_shortcut(shortcuts, script)))
    {
        return Err(ScriptRefusal::WaitsInUse(script));
    }
    if existing.is_none()
        && context
            .scripts
            .is_some_and(|scripts| scripts.len() >= MAX_SCRIPTS)
    {
        return Err(ScriptRefusal::TooManyScripts);
    }
    Ok(())
}

fn validate_remove(context: ScriptContext<'_>, script: u64) -> Result<(), ScriptRefusal> {
    if script == 0 {
        return Err(ScriptRefusal::InvalidScriptId);
    }
    if let Some(scripts) = context.scripts
        && !scripts.iter().any(|candidate| candidate.id == script)
    {
        return Err(ScriptRefusal::UnknownScript(script));
    }
    if script_is_running(context, script) {
        return Err(ScriptRefusal::ScriptRunning(script));
    }
    if context
        .cue_lists
        .is_some_and(|cue_lists| script_is_run_by_cue(cue_lists, script))
    {
        return Err(ScriptRefusal::RunByCue(script));
    }
    Ok(())
}

fn validate_run(context: ScriptContext<'_>, script: u64) -> Result<(), ScriptRefusal> {
    if script == 0 {
        return Err(ScriptRefusal::InvalidScriptId);
    }
    let found = match context.scripts {
        Some(scripts) => Some(
            scripts
                .iter()
                .find(|candidate| candidate.id == script)
                .ok_or(ScriptRefusal::UnknownScript(script))?,
        ),
        None => None,
    };
    if let Some(found) = found
        && !found.source_hidden
    {
        if let Some(check) = check_script_syntax(&found.spec.source) {
            return Err(ScriptRefusal::Syntax {
                line: check.at.line,
                column: check.at.column,
            });
        }
        if script_is_running(context, script) {
            return Err(ScriptRefusal::ScriptRunning(script));
        }
        if script_waits(&found.spec.source)
            && waiting_runs(context).is_some_and(|count| count >= MAX_SCRIPT_RUNS)
        {
            return Err(ScriptRefusal::RunLimit);
        }
        return Ok(());
    }
    if script_is_running(context, script) {
        return Err(ScriptRefusal::ScriptRunning(script));
    }
    Ok(())
}

fn validate_stop(context: ScriptContext<'_>, runs: &[u64]) -> Result<(), ScriptRefusal> {
    validate_stop_runs(runs)?;
    let Some(active) = context.runs else {
        return Ok(());
    };
    let active_ids: Vec<u64> = active
        .iter()
        .filter_map(|(_, status)| status_run_id(status))
        .collect();
    if runs.is_empty() {
        if active_ids.is_empty() {
            return Err(ScriptRefusal::NoActiveRuns);
        }
        return Ok(());
    }
    for run in runs {
        if !active_ids.contains(run) {
            return Err(ScriptRefusal::UnknownRun(*run));
        }
    }
    Ok(())
}

fn validate_command(
    context: ScriptContext<'_>,
    intent: &ScriptIntent,
) -> Result<(), ScriptRefusal> {
    match intent {
        ScriptIntent::Set {
            script,
            name,
            source,
        } => validate_set(context, *script, name, source),
        ScriptIntent::Remove { script } => validate_remove(context, *script),
        ScriptIntent::Run { script } => validate_run(context, *script),
        ScriptIntent::Stop { runs } => validate_stop(context, runs),
    }
}

/// Coalesces an adjacent script workflow intent when it is a replaceable
/// value.
///
/// Every script intent is ordered: edits are undoable project steps and runs
/// and stops are observable journaled controls, so no two intents are ever
/// merged. The policy lives here so both renderers and the worker queue
/// agree.
#[must_use]
pub fn coalesce_adjacent(_tail: &mut ScriptIntent, _incoming: &ScriptIntent) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        CueListSpec, EditHistoryStatus, EngineIdentity, FadeToBlackCurve, FadeToBlackPosition,
        FadeToBlackState, FaultDetail, MAX_SCRIPT_NAME_BYTES, MAX_SCRIPT_RUNS,
        MAX_SCRIPT_SOURCE_BYTES, ScriptFailureKind, ShortcutSpec, TransitionFavoriteStatus,
        WireCue, WireShortcutCueOperation,
    };
    use fm_types::{InputId, ProjectId};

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

    fn script(id: u64, name: &str, source: &str) -> ScriptStatus {
        ScriptStatus {
            id,
            spec: ScriptSpec {
                name: name.into(),
                source: source.into(),
            },
            source_hidden: false,
        }
    }

    fn hidden_script(id: u64, name: &str) -> ScriptStatus {
        ScriptStatus {
            id,
            spec: ScriptSpec {
                name: name.into(),
                source: String::new(),
            },
            source_hidden: true,
        }
    }

    fn cue(id: u64, script: u64) -> WireCue {
        WireCue {
            id,
            name: format!("Cue {id}"),
            auto_follow: false,
            actions: vec![WireCueAction::RunScript { script }],
        }
    }

    fn cue_list(id: u64, script: u64) -> CueListStatus {
        CueListStatus {
            id,
            spec: CueListSpec {
                name: format!("List {id}"),
                cues: vec![cue(1, script)],
            },
            state: fm_protocol::CueRunStatus {
                standby: Some(1),
                ..fm_protocol::CueRunStatus::default()
            },
        }
    }

    fn shortcut(id: u64, action: WireShortcutAction) -> ShortcutStatus {
        ShortcutStatus {
            id,
            spec: ShortcutSpec {
                name: format!("Shortcut {id}"),
                enabled: true,
                key: None,
                osc: None,
                action,
            },
        }
    }

    fn waiting(run: u64) -> ScriptRunStatus {
        ScriptRunStatus::Waiting {
            run,
            started_frame: 10,
            due_frame: 20,
            waits: 1,
            wait_frames: 10,
            line: 1,
        }
    }

    fn faulted(run: u64) -> ScriptRunStatus {
        ScriptRunStatus::Faulted {
            run,
            frame: 30,
            failure: ScriptFailureKind::Refused,
            line: 2,
            column: 1,
            detail: FaultDetail {
                reason: None,
                message: "refused".into(),
            },
        }
    }

    fn fixture_scripts() -> Vec<ScriptStatus> {
        vec![
            script(1, "Preview", "preview 2"),
            script(2, "Waits", "wait 2\npreview 2"),
            script(3, "Title", "title_text 1, 1, \"Hi\""),
            script(4, "Audio", "gain 1, 0"),
            script(5, "Mixed", "preview 2\ngain 1, 0\ntitle_text 1, 1, \"Hi\""),
            script(6, "Quiet", "cut 2"),
            script(7, "Broken", "preview 2 $"),
            hidden_script(8, "Hidden"),
        ]
    }

    fn fixture_cue_lists() -> Vec<CueListStatus> {
        vec![cue_list(1, 2), cue_list(2, 5)]
    }

    fn fixture_shortcuts() -> Vec<ShortcutStatus> {
        vec![
            shortcut(
                1,
                WireShortcutAction::Actions(vec![WireCueAction::RunScript { script: 2 }]),
            ),
            shortcut(2, WireShortcutAction::Script { script: 5 }),
            shortcut(
                3,
                WireShortcutAction::Cue {
                    list: 1,
                    operation: WireShortcutCueOperation::Go { cue: None },
                },
            ),
        ]
    }

    fn fixture_runs() -> Vec<(u64, ScriptRunStatus)> {
        vec![(3, waiting(7)), (4, faulted(8)), (8, waiting(9))]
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

    fn available_gate() -> ScriptGate {
        ScriptGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        )
    }

    fn gate(
        connection_status: StudioConnectionStatus,
        has_view: bool,
        permissions: SessionPermissions,
    ) -> ScriptGate {
        ScriptGate::new(connection_status, has_view, permissions)
    }

    fn context<'a>(
        view: &'a ClientView,
        scripts: &'a [ScriptStatus],
        cue_lists: &'a [CueListStatus],
        shortcuts: &'a [ShortcutStatus],
        runs: &'a [(u64, ScriptRunStatus)],
    ) -> ScriptContext<'a> {
        ScriptContext::from_view(view)
            .with_scripts(scripts)
            .with_cue_lists(cue_lists)
            .with_shortcuts(shortcuts)
            .with_runs(runs)
    }

    #[test]
    fn fixture_is_deterministic_and_covers_scripts_cues_shortcuts_and_runs() {
        let view = fixture_view();
        let scripts = fixture_scripts();
        let cue_lists = fixture_cue_lists();
        let shortcuts = fixture_shortcuts();
        let runs = fixture_runs();
        assert_eq!(view, fixture_view());
        assert_eq!(scripts, fixture_scripts());
        assert_eq!(cue_lists, fixture_cue_lists());
        assert_eq!(shortcuts, fixture_shortcuts());
        assert_eq!(runs, fixture_runs());
        assert_eq!(scripts.len(), 8);
        assert!(scripts.iter().any(|status| status.source_hidden));
        assert_eq!(cue_lists.len(), 2);
        assert_eq!(shortcuts.len(), 3);
        assert_eq!(runs.len(), 3);
        assert_eq!(view.inputs, vec![input(1), input(2), input(3)]);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one gate ordering matrix
    fn gates_follow_connection_view_permission_padlock_and_state_order() {
        let view = fixture_view();
        let scripts = fixture_scripts();
        let cue_lists = fixture_cue_lists();
        let shortcuts = fixture_shortcuts();
        let runs = fixture_runs();
        let ctx = context(&view, &scripts, &cue_lists, &shortcuts, &runs);
        let edit = ScriptIntent::Remove { script: 2 };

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
                ScriptAvailability {
                    control: false,
                    edit: false,
                }
            );
            assert_eq!(
                gate.resolve(ctx, edit.clone()),
                Err(ScriptRefusal::Session(refusal))
            );
        }

        let no_view = gate(
            StudioConnectionStatus::Ready,
            false,
            SessionPermissions::all(),
        );
        assert_eq!(no_view.base_refusal(), Some(Refusal::NotSynchronized));
        assert_eq!(
            no_view.resolve(ctx, edit.clone()),
            Err(ScriptRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            available_gate().resolve(ScriptContext::empty(), edit.clone()),
            Err(ScriptRefusal::Session(Refusal::NotSynchronized))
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
            ScriptAvailability {
                control: true,
                edit: false,
            }
        );
        assert_eq!(
            denied.resolve(ctx, edit.clone()),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );

        let mut locked_view = fixture_view();
        locked_view.edit_locks.project = true;
        let locked_ctx = context(&locked_view, &scripts, &cue_lists, &shortcuts, &runs);
        assert_eq!(
            denied.resolve(locked_ctx, edit.clone()),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        // The padlock precedes running and cue-use state.
        let running = ScriptIntent::Set {
            script: 3,
            name: "Changed".into(),
            source: "cut 2".into(),
        };
        assert_eq!(
            available_gate().resolve(locked_ctx, running.clone()),
            Err(ScriptRefusal::ProjectLocked)
        );
        assert_eq!(
            available_gate().resolve(ctx, running),
            Err(ScriptRefusal::ScriptRunning(3))
        );
        // The padlock precedes the run-by-cue refusal.
        assert_eq!(
            available_gate().resolve(locked_ctx, edit.clone()),
            Err(ScriptRefusal::ProjectLocked)
        );
        assert_eq!(
            available_gate().resolve(ctx, edit.clone()),
            Err(ScriptRefusal::RunByCue(2))
        );

        let control = ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        )
        .with_manual_transition_in_flight(true)
        .with_transition_in_flight(true);
        let script_gate = ScriptGate::from_control(control);
        assert_eq!(script_gate, available_gate());
        let round_trip = script_gate.control_gate();
        assert_eq!(round_trip.connection, StudioConnectionStatus::Ready);
        assert!(round_trip.has_view);
        assert!(!round_trip.manual_transition_in_flight);
        assert!(!round_trip.transition_in_flight);

        let run = ScriptIntent::Run { script: 6 };
        assert_eq!(
            denied.intent_refusal(&edit),
            Some(Refusal::PermissionDenied(ControlPermission::EditProject))
        );
        assert_eq!(denied.intent_refusal(&run), None);
    }

    #[test]
    fn refusal_messages_reuse_script_and_switching_catalog_keys() {
        assert_eq!(
            ScriptRefusal::ProjectLocked.message(),
            Msg::ReasonProjectLocked
        );
        assert_eq!(ScriptRefusal::NotSaved.message(), Msg::ScriptReasonNotSaved);
        assert_eq!(ScriptRefusal::Unsaved.message(), Msg::ScriptReasonUnsaved);
        assert_eq!(
            ScriptRefusal::Unchanged.message(),
            Msg::ScriptReasonUnchanged
        );
        assert_eq!(ScriptRefusal::InvalidName.message(), Msg::ScriptReasonName);
        assert_eq!(
            ScriptRefusal::InvalidSource.message(),
            Msg::ScriptReasonTooLong
        );
        assert_eq!(
            ScriptRefusal::TooManyScripts.message(),
            Msg::ScriptReasonLimit
        );
        assert_eq!(
            ScriptRefusal::ScriptRunning(3).message(),
            Msg::ScriptReasonThisRunning
        );
        assert_eq!(
            ScriptRefusal::RunByCue(2).message(),
            Msg::ScriptReasonRunByCue
        );
        assert_eq!(
            ScriptRefusal::Syntax { line: 1, column: 1 }.message(),
            Msg::ScriptReasonSyntax
        );
        assert_eq!(ScriptRefusal::RunLimit.message(), Msg::ScriptReasonRunLimit);
        assert_eq!(
            ScriptRefusal::UnknownScript(9).message(),
            Msg::ReasonStateDisallows
        );
        assert_eq!(
            ScriptRefusal::SourceHidden(8).message(),
            Msg::ReasonStateDisallows
        );
        assert_eq!(
            ScriptRefusal::InvalidStopRuns.message(),
            Msg::ReasonStateDisallows
        );
        assert_eq!(
            ScriptRefusal::NoActiveRuns.message(),
            Msg::ReasonStateDisallows
        );
        assert_eq!(
            ScriptRefusal::Session(Refusal::PermissionDenied(ControlPermission::Transition))
                .text(Locale::new(Language::Spanish)),
            "esta sesión no tiene el permiso transition"
        );
        assert_ne!(
            ScriptRefusal::RunByCue(2).text(Locale::new(Language::Spanish)),
            ScriptRefusal::RunByCue(2).english()
        );
        assert_eq!(
            ScriptRefusal::from(Refusal::NotReady).message(),
            Refusal::NotReady.message()
        );
        assert_eq!(
            ScriptRefusal::RunLimit.to_string(),
            ScriptRefusal::RunLimit.english()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one set validation matrix
    fn set_maps_exact_payload_and_validates_names_source_state_and_limits() {
        let name = "Script";
        let source = "cut 2";
        assert_eq!(
            ScriptIntent::Set {
                script: 4,
                name: name.into(),
                source: source.into(),
            }
            .command_payload(ScriptContext::empty()),
            Ok(CommandPayload::SetScript {
                script: 4,
                spec: Box::new(ScriptSpec {
                    name: name.into(),
                    source: source.into(),
                }),
                position: None,
            })
        );
        assert_eq!(
            ScriptIntent::Set {
                script: 0,
                name: name.into(),
                source: source.into(),
            }
            .command_payload(ScriptContext::empty()),
            Err(ScriptRefusal::InvalidScriptId)
        );
        for bad_name in [
            " ".to_owned(),
            "n".repeat(MAX_SCRIPT_NAME_BYTES + 1),
            "bad\nname".to_owned(),
        ] {
            assert_eq!(
                ScriptIntent::Set {
                    script: 10,
                    name: bad_name,
                    source: source.into(),
                }
                .command_payload(ScriptContext::empty()),
                Err(ScriptRefusal::InvalidName)
            );
        }
        for bad_source in [
            "s".repeat(MAX_SCRIPT_SOURCE_BYTES + 1),
            "cut 2\0".to_owned(),
        ] {
            assert_eq!(
                ScriptIntent::Set {
                    script: 10,
                    name: name.into(),
                    source: bad_source,
                }
                .command_payload(ScriptContext::empty()),
                Err(ScriptRefusal::InvalidSource)
            );
        }
        assert_eq!(
            ScriptIntent::Set {
                script: 10,
                name: name.into(),
                source: String::new(),
            }
            .command_payload(ScriptContext::empty()),
            Ok(CommandPayload::SetScript {
                script: 10,
                spec: Box::new(ScriptSpec {
                    name: name.into(),
                    source: String::new(),
                }),
                position: None,
            })
        );

        let view = fixture_view();
        let scripts = fixture_scripts();
        let cue_lists = fixture_cue_lists();
        let shortcuts = fixture_shortcuts();
        let runs = fixture_runs();
        let ctx = context(&view, &scripts, &cue_lists, &shortcuts, &runs);

        assert_eq!(
            ScriptIntent::Set {
                script: 1,
                name: "Preview".into(),
                source: "preview 2".into(),
            }
            .command_payload(ctx),
            Err(ScriptRefusal::Unchanged)
        );
        assert_eq!(
            ScriptIntent::Set {
                script: 8,
                name: "Renamed".into(),
                source: "cut 2".into(),
            }
            .command_payload(ctx),
            Err(ScriptRefusal::SourceHidden(8))
        );
        assert_eq!(
            ScriptIntent::Set {
                script: 3,
                name: "Changed".into(),
                source: "cut 2".into(),
            }
            .command_payload(ctx),
            Err(ScriptRefusal::ScriptRunning(3))
        );
        assert_eq!(
            ScriptIntent::Set {
                script: 3,
                name: "Title".into(),
                source: "title_text 1, 1, \"Hi\"".into(),
            }
            .command_payload(ctx),
            Err(ScriptRefusal::ScriptRunning(3))
        );
        // A faulted script is idle enough to edit (its fault clears).
        assert_eq!(
            ScriptIntent::Set {
                script: 4,
                name: "Audio".into(),
                source: "gain 1, 0".into(),
            }
            .command_payload(ctx),
            Err(ScriptRefusal::Unchanged)
        );
        assert!(
            ScriptIntent::Set {
                script: 4,
                name: "Audio 2".into(),
                source: "gain 1, -1000".into(),
            }
            .command_payload(ctx)
            .is_ok()
        );
        assert_eq!(
            ScriptIntent::Set {
                script: 2,
                name: "Waits".into(),
                source: "wait 1\ncut 2".into(),
            }
            .command_payload(ctx),
            Err(ScriptRefusal::WaitsInUse(2))
        );
        assert!(
            ScriptIntent::Set {
                script: 2,
                name: "Waits".into(),
                source: "cut 2".into(),
            }
            .command_payload(ctx)
            .is_ok()
        );
        assert_eq!(
            ScriptIntent::Set {
                script: 5,
                name: "Mixed".into(),
                source: "wait 1\ncut 2".into(),
            }
            .command_payload(ctx),
            Err(ScriptRefusal::WaitsInUse(5))
        );
        // A shortcut that runs the script directly may run one that waits;
        // only inline cue actions may not.
        let direct = [shortcut(9, WireShortcutAction::Script { script: 5 })];
        let direct_ctx = context(&view, &scripts, &[], &direct, &runs);
        assert!(
            ScriptIntent::Set {
                script: 5,
                name: "Mixed".into(),
                source: "wait 1\ncut 2".into(),
            }
            .command_payload(direct_ctx)
            .is_ok()
        );
        let inline = [shortcut(
            9,
            WireShortcutAction::Actions(vec![WireCueAction::RunScript { script: 5 }]),
        )];
        let inline_ctx = context(&view, &scripts, &[], &inline, &runs);
        assert_eq!(
            ScriptIntent::Set {
                script: 5,
                name: "Mixed".into(),
                source: "wait 1\ncut 2".into(),
            }
            .command_payload(inline_ctx),
            Err(ScriptRefusal::WaitsInUse(5))
        );

        let full: Vec<ScriptStatus> = (1..=MAX_SCRIPTS as u64)
            .map(|id| script(id, "Script", "cut 2"))
            .collect();
        let full_ctx = context(&view, &full, &[], &[], &[]);
        assert_eq!(
            ScriptIntent::Set {
                script: 17,
                name: "Script".into(),
                source: "cut 2".into(),
            }
            .command_payload(full_ctx),
            Err(ScriptRefusal::TooManyScripts)
        );
        assert!(
            ScriptIntent::Set {
                script: 1,
                name: "Renamed".into(),
                source: "cut 2".into(),
            }
            .command_payload(full_ctx)
            .is_ok()
        );
        // Without a context only structural bounds apply.
        assert!(
            ScriptIntent::Set {
                script: 8,
                name: "Renamed".into(),
                source: "wait 1\ncut".into(),
            }
            .command_payload(ScriptContext::empty())
            .is_ok()
        );
    }

    #[test]
    fn remove_maps_exact_payload_and_refuses_unknown_running_and_cue_use() {
        assert_eq!(
            ScriptIntent::Remove { script: 4 }.command_payload(ScriptContext::empty()),
            Ok(CommandPayload::RemoveScript { script: 4 })
        );
        assert_eq!(
            ScriptIntent::Remove { script: 0 }.command_payload(ScriptContext::empty()),
            Err(ScriptRefusal::InvalidScriptId)
        );

        let view = fixture_view();
        let scripts = fixture_scripts();
        let cue_lists = fixture_cue_lists();
        let shortcuts = fixture_shortcuts();
        let runs = fixture_runs();
        let ctx = context(&view, &scripts, &cue_lists, &shortcuts, &runs);
        assert_eq!(
            ScriptIntent::Remove { script: 99 }.command_payload(ctx),
            Err(ScriptRefusal::UnknownScript(99))
        );
        assert_eq!(
            ScriptIntent::Remove { script: 3 }.command_payload(ctx),
            Err(ScriptRefusal::ScriptRunning(3))
        );
        assert_eq!(
            ScriptIntent::Remove { script: 2 }.command_payload(ctx),
            Err(ScriptRefusal::RunByCue(2))
        );
        assert_eq!(
            ScriptIntent::Remove { script: 4 }.command_payload(ctx),
            Ok(CommandPayload::RemoveScript { script: 4 })
        );
        assert_eq!(
            ScriptIntent::Remove { script: 6 }.command_payload(ctx),
            Ok(CommandPayload::RemoveScript { script: 6 })
        );
        assert_eq!(
            available_gate().resolve(ctx, ScriptIntent::Remove { script: 2 }),
            Err(ScriptRefusal::RunByCue(2))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one run validation and permission matrix
    fn run_maps_exact_payload_and_validates_syntax_running_limit_and_permissions() {
        assert_eq!(
            ScriptIntent::Run { script: 4 }.command_payload(ScriptContext::empty()),
            Ok(CommandPayload::RunScript { script: 4 })
        );
        assert_eq!(
            ScriptIntent::Run { script: 0 }.command_payload(ScriptContext::empty()),
            Err(ScriptRefusal::InvalidScriptId)
        );

        let view = fixture_view();
        let scripts = fixture_scripts();
        let cue_lists = fixture_cue_lists();
        let shortcuts = fixture_shortcuts();
        let runs = fixture_runs();
        let ctx = context(&view, &scripts, &cue_lists, &shortcuts, &runs);
        assert_eq!(
            ScriptIntent::Run { script: 99 }.command_payload(ctx),
            Err(ScriptRefusal::UnknownScript(99))
        );
        let syntax = check_script_syntax("preview 2 $").unwrap();
        assert_eq!(
            ScriptIntent::Run { script: 7 }.command_payload(ctx),
            Err(ScriptRefusal::Syntax {
                line: syntax.at.line,
                column: syntax.at.column,
            })
        );
        assert_eq!(
            ScriptIntent::Run { script: 3 }.command_payload(ctx),
            Err(ScriptRefusal::ScriptRunning(3))
        );
        // A faulted script may run again; a new run clears its fault.
        assert!(ScriptIntent::Run { script: 4 }.command_payload(ctx).is_ok());
        assert!(ScriptIntent::Run { script: 6 }.command_payload(ctx).is_ok());

        let seven_waiting: Vec<(u64, ScriptRunStatus)> =
            (1..=7).map(|index| (20 + index, waiting(index))).collect();
        let seven_ctx = context(&view, &scripts, &cue_lists, &shortcuts, &seven_waiting);
        assert!(
            ScriptIntent::Run { script: 2 }
                .command_payload(seven_ctx)
                .is_ok()
        );
        let eight_waiting: Vec<(u64, ScriptRunStatus)> = (1..=MAX_SCRIPT_RUNS as u64)
            .map(|index| (20 + index, waiting(index)))
            .collect();
        let eight_ctx = context(&view, &scripts, &cue_lists, &shortcuts, &eight_waiting);
        assert_eq!(
            ScriptIntent::Run { script: 2 }.command_payload(eight_ctx),
            Err(ScriptRefusal::RunLimit)
        );
        // A script without a wait does not need a run slot.
        assert!(
            ScriptIntent::Run { script: 6 }
                .command_payload(eight_ctx)
                .is_ok()
        );
        // A withheld source cannot be inspected for syntax or waits.
        let hidden_runs = [(8, waiting(1))];
        let hidden_ctx = context(&view, &scripts, &cue_lists, &shortcuts, &hidden_runs);
        assert_eq!(
            ScriptIntent::Run { script: 8 }.command_payload(hidden_ctx),
            Err(ScriptRefusal::ScriptRunning(8))
        );
        let empty_runs: [(u64, ScriptRunStatus); 0] = [];
        let hidden_idle_ctx = context(&view, &scripts, &cue_lists, &shortcuts, &empty_runs);
        assert!(
            ScriptIntent::Run { script: 8 }
                .command_payload(hidden_idle_ctx)
                .is_ok()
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
            transition_only.resolve(ctx, ScriptIntent::Run { script: 1 }),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::SelectPreview
            )))
        );
        let preview = gate(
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
            preview.resolve(ctx, ScriptIntent::Run { script: 4 }),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::ControlAudio
            )))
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
            preview_audio.resolve(ctx, ScriptIntent::Run { script: 3 }),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        // Missing permissions are reported in Preview, audio, title order.
        assert_eq!(
            transition_only.resolve(ctx, ScriptIntent::Run { script: 5 }),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::SelectPreview
            )))
        );
        assert_eq!(
            preview.resolve(ctx, ScriptIntent::Run { script: 5 }),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::ControlAudio
            )))
        );
        assert_eq!(
            preview_audio.resolve(ctx, ScriptIntent::Run { script: 5 }),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert!(
            transition_only
                .resolve(ctx, ScriptIntent::Run { script: 6 })
                .is_ok()
        );
        // A syntax error has no verbs, so syntax is reported next.
        assert!(matches!(
            available_gate().resolve(ctx, ScriptIntent::Run { script: 7 }),
            Err(ScriptRefusal::Syntax { .. })
        ));
        // The transition gate precedes unknown scripts and syntax errors.
        assert_eq!(
            gate(
                StudioConnectionStatus::Ready,
                true,
                SessionPermissions::none(),
            )
            .resolve(ctx, ScriptIntent::Run { script: 99 }),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );

        let draft = ScriptDraft::from_status(&scripts[0]);
        assert!(
            available_gate()
                .resolve_with_draft(ctx, Some(&draft), ScriptIntent::Run { script: 1 })
                .is_ok()
        );
        let mut dirty = ScriptDraft::from_status(&scripts[0]);
        dirty.source.push_str("\ncut 2");
        assert_eq!(
            available_gate().resolve_with_draft(ctx, Some(&dirty), ScriptIntent::Run { script: 1 }),
            Err(ScriptRefusal::Unsaved)
        );
        let unsaved = ScriptDraft::new(99);
        assert_eq!(
            available_gate().resolve_with_draft(
                ctx,
                Some(&unsaved),
                ScriptIntent::Run { script: 99 }
            ),
            Err(ScriptRefusal::NotSaved)
        );
        let mut other = ScriptDraft::from_status(&scripts[1]);
        other.name.push_str(" edited");
        assert!(
            available_gate()
                .resolve_with_draft(ctx, Some(&other), ScriptIntent::Run { script: 1 })
                .is_ok()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one stop validation matrix
    fn stop_maps_exact_payload_and_validates_selection_order_and_active_runs() {
        assert_eq!(
            ScriptIntent::Stop {
                runs: vec![1, 2, 8]
            }
            .command_payload(ScriptContext::empty()),
            Ok(CommandPayload::StopScript {
                runs: vec![1, 2, 8],
            })
        );
        assert_eq!(
            ScriptIntent::Stop { runs: Vec::new() }.command_payload(ScriptContext::empty()),
            Ok(CommandPayload::StopScript { runs: Vec::new() })
        );
        for runs in [
            vec![0],
            vec![1, 1],
            vec![2, 1],
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9],
        ] {
            assert_eq!(
                ScriptIntent::Stop { runs }.command_payload(ScriptContext::empty()),
                Err(ScriptRefusal::InvalidStopRuns)
            );
        }
        assert_eq!(
            ScriptIntent::Stop {
                runs: (1..=MAX_SCRIPT_RUNS as u64).collect(),
            }
            .command_payload(ScriptContext::empty()),
            Ok(CommandPayload::StopScript {
                runs: (1..=MAX_SCRIPT_RUNS as u64).collect(),
            })
        );

        let view = fixture_view();
        let scripts = fixture_scripts();
        let cue_lists = fixture_cue_lists();
        let shortcuts = fixture_shortcuts();
        let runs = fixture_runs();
        let ctx = context(&view, &scripts, &cue_lists, &shortcuts, &runs);
        assert_eq!(
            ScriptIntent::Stop { runs: vec![7] }.command_payload(ctx),
            Ok(CommandPayload::StopScript { runs: vec![7] })
        );
        assert_eq!(
            ScriptIntent::Stop { runs: vec![8] }.command_payload(ctx),
            Ok(CommandPayload::StopScript { runs: vec![8] })
        );
        assert_eq!(
            ScriptIntent::Stop { runs: vec![7, 8] }.command_payload(ctx),
            Ok(CommandPayload::StopScript { runs: vec![7, 8] })
        );
        assert_eq!(
            ScriptIntent::Stop { runs: vec![9] }.command_payload(ctx),
            Ok(CommandPayload::StopScript { runs: vec![9] })
        );
        assert_eq!(
            ScriptIntent::Stop { runs: vec![10] }.command_payload(ctx),
            Err(ScriptRefusal::UnknownRun(10))
        );
        assert_eq!(
            ScriptIntent::Stop { runs: Vec::new() }.command_payload(ctx),
            Ok(CommandPayload::StopScript { runs: Vec::new() })
        );
        let empty: [(u64, ScriptRunStatus); 0] = [];
        let empty_ctx = context(&view, &scripts, &cue_lists, &shortcuts, &empty);
        assert_eq!(
            ScriptIntent::Stop { runs: Vec::new() }.command_payload(empty_ctx),
            Err(ScriptRefusal::NoActiveRuns)
        );
        assert_eq!(
            ScriptIntent::Stop { runs: vec![7] }.command_payload(empty_ctx),
            Err(ScriptRefusal::UnknownRun(7))
        );
        let idle_runs = [(3, ScriptRunStatus::Idle)];
        let idle_ctx = context(&view, &scripts, &cue_lists, &shortcuts, &idle_runs);
        assert_eq!(
            ScriptIntent::Stop { runs: Vec::new() }.command_payload(idle_ctx),
            Err(ScriptRefusal::NoActiveRuns)
        );

        let no_transition = gate(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::none(),
        );
        assert_eq!(
            no_transition.resolve(ctx, ScriptIntent::Stop { runs: vec![7] }),
            Err(ScriptRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
        assert!(
            available_gate()
                .resolve(ctx, ScriptIntent::Stop { runs: vec![7] })
                .is_ok()
        );
        let mut locked_view = fixture_view();
        locked_view.edit_locks.project = true;
        let locked_ctx = context(&locked_view, &scripts, &cue_lists, &shortcuts, &runs);
        assert!(
            available_gate()
                .resolve(locked_ctx, ScriptIntent::Stop { runs: vec![7] })
                .is_ok()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one source preview and draft matrix
    fn preview_draft_run_table_and_pending_helpers_are_bounded_and_deterministic() {
        let complex = ScriptSourcePreview::of("preview 2\ngain 1, 0\ntitle_text 1, 1, \"Hi\"");
        assert!(complex.source_valid);
        assert_eq!(complex.syntax, None);
        assert!(!complex.waits);
        assert_eq!(
            complex.verbs,
            vec![ScriptVerb::Preview, ScriptVerb::TitleText, ScriptVerb::Gain,]
        );
        assert_eq!(
            complex.permissions,
            ScriptSourcePermissions {
                select_preview: true,
                control_audio: true,
                edit_project: true,
            }
        );
        let waits = ScriptSourcePreview::of("wait 2\ncut 2");
        assert!(waits.source_valid);
        assert!(waits.waits);
        assert_eq!(waits.syntax, None);
        assert_eq!(waits.verbs, vec![ScriptVerb::Cut]);
        assert_eq!(waits.permissions, ScriptSourcePermissions::none());
        let broken = ScriptSourcePreview::of("preview 2 $");
        assert!(broken.source_valid);
        assert!(broken.syntax.is_some());
        assert!(!broken.waits);
        assert!(broken.verbs.is_empty());
        assert_eq!(broken.permissions, ScriptSourcePermissions::none());
        let too_long = ScriptSourcePreview::of(&"x".repeat(MAX_SCRIPT_SOURCE_BYTES + 1));
        assert!(!too_long.source_valid);
        assert_eq!(too_long.bytes, MAX_SCRIPT_SOURCE_BYTES + 1);
        assert!(too_long.syntax.is_none());
        assert!(!too_long.waits);
        assert!(too_long.verbs.is_empty());
        let control = ScriptSourcePreview::of("cut 2\0");
        assert!(!control.source_valid);
        assert!(control.syntax.is_none());
        assert!(control.verbs.is_empty());

        assert_eq!(
            verb_permission(ScriptVerb::Preview),
            Some(ControlPermission::SelectPreview)
        );
        assert_eq!(
            verb_permission(ScriptVerb::Gain),
            Some(ControlPermission::ControlAudio)
        );
        assert_eq!(
            verb_permission(ScriptVerb::TitleAdd),
            Some(ControlPermission::EditProject)
        );
        assert_eq!(verb_permission(ScriptVerb::Cut), None);
        let all = ScriptSourcePermissions {
            select_preview: true,
            control_audio: true,
            edit_project: true,
        };
        assert_eq!(
            all.first_missing(SessionPermissions::none()),
            Some(ControlPermission::SelectPreview)
        );
        assert_eq!(
            all.first_missing(SessionPermissions {
                select_preview: true,
                transition: true,
                control_audio: false,
                edit_project: false,
            }),
            Some(ControlPermission::ControlAudio)
        );
        assert_eq!(
            all.first_missing(SessionPermissions {
                select_preview: true,
                transition: true,
                control_audio: true,
                edit_project: false,
            }),
            Some(ControlPermission::EditProject)
        );
        assert_eq!(all.first_missing(SessionPermissions::all()), None);

        let scripts = fixture_scripts();
        let draft = ScriptDraft::new(31);
        assert!(draft.is_dirty());
        assert!(!draft.is_saved(&scripts));
        assert!(draft.preview().source_valid);
        assert_eq!(
            draft.set_intent(),
            ScriptIntent::Set {
                script: 31,
                name: String::new(),
                source: String::new(),
            }
        );
        let mut loaded = ScriptDraft::from_status(&scripts[0]);
        assert!(!loaded.is_dirty());
        assert!(loaded.is_saved(&scripts));
        assert_eq!(loaded.preview().bytes, "preview 2".len());
        loaded.name = "Edited".into();
        assert!(loaded.is_dirty());
        let remote = script(1, "Remote", "cut 2");
        assert!(!loaded.follow(&remote));
        assert_eq!(loaded.name, "Edited");
        loaded.name = "Remote".into();
        loaded.source = "cut 2".into();
        assert!(loaded.follow(&remote));
        assert!(!loaded.is_dirty());
        assert!(!loaded.follow(&remote));
        loaded.name = "Clean".into();
        loaded.source = "cut 3".into();
        loaded.loaded = Some(("Clean".into(), "cut 3".into()));
        let changed = script(1, "Changed", "cut 4");
        assert!(loaded.follow(&changed));
        assert_eq!(
            (loaded.name.as_str(), loaded.source.as_str()),
            ("Changed", "cut 4")
        );
        assert!(!loaded.follow(&script(2, "Other", "cut 2")));

        let mut table = ScriptRunTable::new();
        assert_eq!(table.waiting_count(), 0);
        assert_eq!(table.status(3), ScriptRunStatus::Idle);
        assert!(table.active_runs().is_empty());
        for (script, status) in fixture_runs() {
            table.observe(script, status);
        }
        table.observe(5, ScriptRunStatus::Idle);
        assert_eq!(table.status(3), waiting(7));
        assert_eq!(table.waiting_count(), 2);
        assert!(table.contains_run(7));
        assert!(table.contains_run(8));
        assert!(table.contains_run(9));
        assert!(!table.contains_run(10));
        assert_eq!(table.run_script(8), Some(4));
        assert_eq!(table.run_script(10), None);
        assert_eq!(
            table
                .active_runs()
                .iter()
                .map(|(_, status)| status_run_id(status).unwrap())
                .collect::<Vec<_>>(),
            vec![7, 8, 9]
        );
        assert_eq!(table.as_slice().len(), 3);
        table.observe(3, ScriptRunStatus::Idle);
        assert_eq!(table.status(3), ScriptRunStatus::Idle);
        assert!(!table.contains_run(7));
        let rebuilt = ScriptRunTable::from_entries([
            (4, faulted(8)),
            (3, waiting(7)),
            (5, ScriptRunStatus::Idle),
        ]);
        assert_eq!(rebuilt.as_slice().len(), 2);
        assert_eq!(
            rebuilt
                .active_runs()
                .iter()
                .map(|(script, _)| *script)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );

        let payloads = [
            CommandPayload::SetScript {
                script: 1,
                spec: Box::new(ScriptSpec {
                    name: "Script".into(),
                    source: "cut 2".into(),
                }),
                position: None,
            },
            CommandPayload::RunScript { script: 1 },
            CommandPayload::RemoveScript { script: 2 },
            CommandPayload::StopScript { runs: vec![7, 8] },
            CommandPayload::StopScript { runs: vec![8, 9] },
            CommandPayload::StopScript { runs: Vec::new() },
            CommandPayload::Cut,
        ];
        let pending = ScriptPendingState::from_payloads(&payloads);
        assert_eq!(pending.pending_scripts, vec![1, 2]);
        assert_eq!(pending.pending_run_stops, vec![7, 8, 9]);
        assert!(pending.stop_all_pending);
        assert!(pending.is_script_pending(1));
        assert!(pending.is_script_pending(2));
        assert!(!pending.is_script_pending(3));
        assert!(pending.is_run_stop_pending(9));
        assert!(!pending.is_run_stop_pending(10));
    }

    #[test]
    fn coalescing_preserves_order_and_pending_queue_saturates_losslessly() {
        let set = ScriptIntent::Set {
            script: 1,
            name: "Script".into(),
            source: "cut 2".into(),
        };
        let remove = ScriptIntent::Remove { script: 1 };
        let run = ScriptIntent::Run { script: 1 };
        let stop = ScriptIntent::Stop { runs: vec![1] };
        assert_eq!(set.command_kind(), ScriptCommandKind::Set);
        assert_eq!(remove.command_kind(), ScriptCommandKind::Remove);
        assert_eq!(run.command_kind(), ScriptCommandKind::Run);
        assert_eq!(stop.command_kind(), ScriptCommandKind::Stop);
        assert_eq!(set.script_id(), Some(1));
        assert_eq!(stop.script_id(), None);
        for (mut tail, incoming) in [
            (set.clone(), set.clone()),
            (remove.clone(), remove.clone()),
            (run.clone(), run.clone()),
            (stop.clone(), stop.clone()),
            (run.clone(), stop.clone()),
        ] {
            let before = tail.clone();
            assert!(!coalesce_adjacent(&mut tail, &incoming));
            assert_eq!(tail, before);
            assert!(tail.is_ordered());
            assert!(!tail.is_replaceable());
        }

        let mut queue = PendingQueue::new(2);
        assert_eq!(queue.push_with(set.clone(), coalesce_adjacent), Ok(()));
        assert_eq!(queue.push_with(remove.clone(), coalesce_adjacent), Ok(()));
        assert_eq!(
            queue.push_with(run.clone(), coalesce_adjacent),
            Err(QueueFull)
        );
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.drain().collect::<Vec<_>>(), vec![set, remove]);
    }

    #[test]
    fn deterministic_trace_produces_identical_refusals_and_payloads() {
        let trace = || {
            let view = fixture_view();
            let scripts = fixture_scripts();
            let cue_lists = fixture_cue_lists();
            let shortcuts = fixture_shortcuts();
            let runs = fixture_runs();
            let ctx = context(&view, &scripts, &cue_lists, &shortcuts, &runs);
            let gate = available_gate();
            let intents = vec![
                ScriptIntent::Set {
                    script: 1,
                    name: "Preview".into(),
                    source: "preview 2".into(),
                },
                ScriptIntent::Set {
                    script: 0,
                    name: "Bad".into(),
                    source: "cut 2".into(),
                },
                ScriptIntent::Remove { script: 99 },
                ScriptIntent::Remove { script: 2 },
                ScriptIntent::Run { script: 7 },
                ScriptIntent::Stop { runs: vec![10] },
                ScriptIntent::Stop { runs: Vec::new() },
            ];
            let results: Vec<_> = intents
                .into_iter()
                .map(|intent| {
                    let resolved = gate.resolve(ctx, intent);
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
        assert_eq!(first[0].0, Err(ScriptRefusal::Unchanged));
        assert_eq!(first[1].0, Err(ScriptRefusal::InvalidScriptId));
        assert_eq!(first[2].0, Err(ScriptRefusal::UnknownScript(99)));
        assert_eq!(first[3].0, Err(ScriptRefusal::RunByCue(2)));
        assert!(matches!(first[4].0, Err(ScriptRefusal::Syntax { .. })));
        assert_eq!(first[5].0, Err(ScriptRefusal::UnknownRun(10)));
        assert!(first[6].0.is_ok());
        assert!(first[6].1.is_ok());
    }
    #[test]
    fn save_remove_and_run_blocks_follow_gates_context_and_runs() {
        let view = fixture_view();
        let scripts = fixture_scripts();
        let cue_lists = fixture_cue_lists();
        let shortcuts = fixture_shortcuts();
        let runs = fixture_runs();
        let ctx = context(&view, &scripts, &cue_lists, &shortcuts, &runs);
        let gate = available_gate();
        assert_eq!(
            save_block(gate, ctx, 1, "Preview", "preview 2", false),
            Some(ScriptRefusal::Unchanged.english())
        );
        assert_eq!(save_block(gate, ctx, 9, "New", "cut 2", true), None);
        assert_eq!(
            remove_block(gate, ctx, 2, true, false),
            Some(ScriptRefusal::RunByCue(2).english())
        );
        assert_eq!(remove_block(gate, ctx, 6, true, false), None);
        assert_eq!(
            remove_block(gate, ctx, 6, false, false),
            Some(ScriptRefusal::NotSaved.english())
        );

        let table = ScriptRunTable::from_entries(runs.clone());
        let all = SessionPermissions::all();
        assert_eq!(run_block(gate, &table, all, 6, true, false, "cut 2"), None);
        let no_transition = ScriptGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                transition: false,
                ..all
            },
        );
        assert_eq!(
            run_block(no_transition, &table, all, 6, true, false, "cut 2"),
            Some(
                ScriptRefusal::Session(Refusal::PermissionDenied(ControlPermission::Transition))
                    .english()
            )
        );
        assert_eq!(
            run_block(gate, &table, all, 8, true, false, "wait 5\ncut 2"),
            Some(ScriptRefusal::ScriptRunning(8).english())
        );
        assert_eq!(
            run_block(gate, &table, all, 2, true, false, "wait 5\ncut 2"),
            None
        );
        assert_eq!(
            run_block(gate, &table, all, 2, false, false, "cut 2"),
            Some(ScriptRefusal::NotSaved.english())
        );
        assert_eq!(
            run_block(gate, &table, all, 2, true, true, "cut 2"),
            Some(ScriptRefusal::Unsaved.english())
        );
        assert_eq!(
            run_block(
                gate,
                &table,
                SessionPermissions::none(),
                2,
                true,
                false,
                "preview 2"
            ),
            Some(
                ScriptRefusal::Session(Refusal::PermissionDenied(ControlPermission::SelectPreview))
                    .english()
            )
        );
        let syntax = check_script_syntax("preview 2 $").unwrap();
        assert_eq!(
            run_block(gate, &table, all, 6, true, false, "preview 2 $"),
            Some(
                ScriptRefusal::Syntax {
                    line: syntax.at.line,
                    column: syntax.at.column
                }
                .english()
            )
        );
        let full = ScriptRunTable::from_entries(
            (1..=u64::try_from(MAX_SCRIPT_RUNS).unwrap()).map(|id| (id, waiting(id))),
        );
        assert_eq!(
            run_block(gate, &full, all, 99, true, false, "wait 5"),
            Some(ScriptRefusal::RunLimit.english())
        );
    }
}
