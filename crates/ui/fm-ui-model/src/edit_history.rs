//! Undo, redo, project edit padlocks and command-refusal presentation.
//!
//! Pure view-model helpers decide history availability, the project padlock
//! toggle, edit-lock summaries, lock reasons and localized refusal wording.
//! The menu, top bar and keyboard handler only draw or map them to shell
//! intents; history itself lives on the server and is shared by every editor,
//! so Undo and Redo always name the edit the operator saw
//! ([`EditHistoryStatus::next_undo`]) and the server refuses a different one
//! instead of reverting someone else's later work.

use core::num::NonZeroU128;

use fm_protocol::{CommandResult, FieldIssue, RefusalReason};
use fm_types::InputId;

use crate::i18n::{Arg, Locale, Msg, unavailable};
use crate::switching::{ControlGate, ControlPermission};
use crate::{ClientView, EditHistoryStatus, Refusal};

/// Keyboard shortcut text for Undo.
pub const UNDO_SHORTCUT: &str = "Ctrl+Z";
/// Keyboard shortcut text for Redo.
pub const REDO_SHORTCUT: &str = "Ctrl+Shift+Z";

/// Why the project padlock blocks an edit.
pub const PROJECT_LOCKED_REASON: &str = Msg::ReasonProjectLocked.en();
/// Why an input's own padlock blocks an edit.
pub const INPUT_LOCKED_REASON: &str = Msg::ReasonInputLocked.en();
/// Why Undo is unavailable with an empty history.
pub const NOTHING_TO_UNDO_REASON: &str = Msg::ReasonNothingToUndo.en();
/// Why Redo is unavailable with an empty history.
pub const NOTHING_TO_REDO_REASON: &str = Msg::ReasonNothingToRedo.en();

/// Which side of the shared history an action walks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryVerb {
    Undo,
    Redo,
}

/// Availability of one history action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryActionAvailability {
    /// The edit revision the action targets; `Some` exactly when enabled.
    pub expected_edit: Option<u64>,
    /// Why the action is unavailable; empty when enabled.
    pub reason: &'static str,
    /// Whether the project padlock is what blocks the action.
    pub locked: bool,
    /// Entries on this side of the shared history.
    pub depth: u16,
}

impl HistoryActionAvailability {
    /// Whether the action is available.
    #[must_use]
    pub const fn enabled(self) -> bool {
        self.expected_edit.is_some()
    }

    const fn available(edit: u64, depth: u16) -> Self {
        Self {
            expected_edit: Some(edit),
            reason: "",
            locked: false,
            depth,
        }
    }

    const fn unavailable(reason: &'static str, locked: bool, depth: u16) -> Self {
        Self {
            expected_edit: None,
            reason,
            locked,
            depth,
        }
    }

    /// Menu label: the verb plus the revision it reverts or reapplies, so the
    /// operator sees which shared edit the action targets.
    #[must_use]
    pub fn menu_label(self, locale: Locale, verb: HistoryVerb) -> String {
        let (plain, at) = match verb {
            HistoryVerb::Undo => (Msg::Undo, Msg::UndoEditAt),
            HistoryVerb::Redo => (Msg::Redo, Msg::RedoEditAt),
        };
        match self.expected_edit {
            Some(edit) => locale.format(at, &[("revision", Arg::Plain(edit))]),
            None => locale.text(plain).to_owned(),
        }
    }

    /// Hover text: what the action does, its key, and the history depth.
    #[must_use]
    pub fn hover(self, locale: Locale, verb: HistoryVerb, shortcut: &str) -> String {
        let steps = match self.depth {
            0 => locale.text(Msg::HistoryEmpty).to_owned(),
            depth => locale.format(Msg::HistorySteps, &[("count", Arg::from(depth))]),
        };
        let (plain, at) = match verb {
            HistoryVerb::Undo => (Msg::Undo, Msg::UndoHoverAt),
            HistoryVerb::Redo => (Msg::Redo, Msg::RedoHoverAt),
        };
        let shortcut = locale.keys(shortcut);
        match self.expected_edit {
            Some(edit) => format!(
                "{}  [{shortcut}]\n{steps}",
                locale.format(at, &[("revision", Arg::Plain(edit))])
            ),
            None => format!(
                "{}  [{shortcut}]\n{steps}\n{}",
                locale.text(plain),
                unavailable(locale, self.reason)
            ),
        }
    }
}

/// Undo and Redo availability for one frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EditHistoryAvailability {
    pub undo: HistoryActionAvailability,
    pub redo: HistoryActionAvailability,
}

impl EditHistoryAvailability {
    /// The edit revision Undo targets, when Undo is available.
    #[must_use]
    pub const fn undo_expected_edit(self) -> Option<u64> {
        self.undo.expected_edit
    }

    /// The edit revision Redo targets, when Redo is available.
    #[must_use]
    pub const fn redo_expected_edit(self) -> Option<u64> {
        self.redo.expected_edit
    }
}

/// Computes Undo and Redo availability in the order an operator would fix
/// it: connection, synchronized state, `edit_project` permission, the
/// project padlock, then an empty history.
#[must_use]
pub fn edit_history_availability(
    gate: ControlGate,
    view: Option<&ClientView>,
) -> EditHistoryAvailability {
    let blocked = match gate.control_refusal(ControlPermission::EditProject) {
        Some(refusal) => Some((refusal.english(), false)),
        None => view
            .is_some_and(|view| view.edit_locks.project)
            .then_some((PROJECT_LOCKED_REASON, true)),
    };
    let history = view.map_or_else(EditHistoryStatus::default, |view| view.edit_history);
    let side = |next: Option<u64>, depth: u16, empty: &'static str| match (blocked, next) {
        (Some((reason, locked)), _) => {
            HistoryActionAvailability::unavailable(reason, locked, depth)
        }
        (None, None) => HistoryActionAvailability::unavailable(empty, false, depth),
        (None, Some(edit)) => HistoryActionAvailability::available(edit, depth),
    };
    EditHistoryAvailability {
        undo: side(
            history.next_undo,
            history.undo_depth,
            NOTHING_TO_UNDO_REASON,
        ),
        redo: side(
            history.next_redo,
            history.redo_depth,
            NOTHING_TO_REDO_REASON,
        ),
    }
}

/// The top-bar padlock: current project lock state and whether it toggles.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PadlockToggle {
    /// Whether the project-wide edit padlock is engaged.
    pub locked: bool,
    /// Whether this session may toggle it now.
    pub enabled: bool,
    /// Why toggling is unavailable; empty when enabled.
    pub reason: &'static str,
}

impl PadlockToggle {
    /// Short top-bar label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        if self.locked {
            Msg::Locked.en()
        } else {
            Msg::Unlocked.en()
        }
    }

    /// Hover text describing the state and the click action.
    #[must_use]
    pub const fn hover(self) -> &'static str {
        if self.locked {
            Msg::PadlockHoverLocked.en()
        } else {
            Msg::PadlockHoverUnlocked.en()
        }
    }

    /// Edit menu wording for the toggle.
    #[must_use]
    pub const fn menu_label(self) -> &'static str {
        if self.locked {
            Msg::PadlockMenuUnlock.en()
        } else {
            Msg::PadlockMenuLock.en()
        }
    }
}

/// Computes the padlock state and whether this session may toggle it. The
/// padlock is an `edit_project` action and is never blocked by itself.
#[must_use]
pub fn padlock_toggle(gate: ControlGate, view: Option<&ClientView>) -> PadlockToggle {
    let locked = view.is_some_and(|view| view.edit_locks.project);
    let refusal = gate.control_refusal(ControlPermission::EditProject);
    let enabled = refusal.is_none();
    PadlockToggle {
        locked,
        enabled,
        reason: if enabled {
            ""
        } else {
            refusal.map_or(Msg::ReasonStateDisallows.en(), Refusal::english)
        },
    }
}

/// Console-wide padlock facts that badge editable controls.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EditLockSummary {
    /// The project-wide padlock is engaged.
    pub project: bool,
    /// Inputs with their own padlock engaged.
    pub locked_inputs: usize,
}

impl EditLockSummary {
    /// Whether any padlock is engaged.
    #[must_use]
    pub const fn any(self) -> bool {
        self.project || self.locked_inputs > 0
    }

    /// Short chip text for the input bank header, if any lock applies.
    #[must_use]
    pub fn bank_chip(self, locale: Locale) -> Option<String> {
        if self.project {
            Some(locale.text(Msg::EditsLocked).to_owned())
        } else if self.locked_inputs > 0 {
            Some(locale.format(
                Msg::InputsLockedChip,
                &[("count", Arg::from(self.locked_inputs))],
            ))
        } else {
            None
        }
    }

    /// One-paragraph explanation of what the padlocks block and keep.
    #[must_use]
    pub fn detail(self, locale: Locale) -> String {
        let inputs = match self.locked_inputs {
            0 => String::new(),
            count => locale.format(Msg::InputsLockedDetail, &[("count", Arg::from(count))]),
        };
        let lead = locale.text(if self.project {
            Msg::ProjectEditsLockedDetail
        } else {
            Msg::ProjectEditsUnlocked
        });
        match (self.project, inputs.is_empty()) {
            (_, true) => lead.to_owned(),
            (true, false) => format!("{lead}\n{inputs}"),
            (false, false) => format!("{lead} {inputs}"),
        }
    }
}

/// Summarizes the replicated padlocks; empty without synchronized state.
#[must_use]
pub fn edit_lock_summary(view: Option<&ClientView>) -> EditLockSummary {
    view.map_or_else(EditLockSummary::default, |view| EditLockSummary {
        project: view.edit_locks.project,
        locked_inputs: view.edit_locks.inputs.len(),
    })
}

/// Returns why Stinger slot setup is blocked by the project padlock, if it is.
/// Slot configuration is a project edit; firing a Stinger is live switching
/// and is never locked.
#[must_use]
pub fn stinger_edit_lock_reason(view: Option<&ClientView>) -> Option<&'static str> {
    view.is_some_and(|view| view.edit_locks.project)
        .then_some(PROJECT_LOCKED_REASON)
}

/// Returns why one input's rename or move is blocked by a padlock, if it is.
#[must_use]
pub fn input_edit_lock_reason(view: Option<&ClientView>, input: InputId) -> Option<&'static str> {
    let locks = &view?.edit_locks;
    if locks.project {
        Some(PROJECT_LOCKED_REASON)
    } else if locks.is_input_locked(input) {
        Some(INPUT_LOCKED_REASON)
    } else {
        None
    }
}

/// A refused command as the console words it (Protocol 2.45): published
/// once with its rejection, toasted in the console language from its typed
/// reason (or a field-issue code the console words). A refusal without
/// either keeps the worker's English text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandRefusalNotice {
    /// The refused command's identifier; each refusal is announced once.
    pub command_id: String,
    /// Top-level rejection code (`conflict`, `not_found`, ...).
    pub code: String,
    /// The daemon's English text, the fallback wording.
    pub message: String,
    pub reason: Option<RefusalReason>,
    /// The stable code of the rejection's first field issue, if any.
    pub issue: Option<String>,
    /// The worker's English error line for this rejection
    /// ([`command_rejection_message`]): the part of
    /// `StudioUiState::error` this refusal explains. Anything else joined
    /// onto that error is not explained by the refusal and is shown too.
    pub error: String,
    /// The script a refused `script_run` asked to run, set by the caller
    /// that sent the command ([`Self::with_command`]). A cue GO whose
    /// script step fails carries the same typed `script_failed` reason
    /// (Protocol 2.60) for a script the console cannot tell, so only this
    /// says which script a stop belongs to.
    pub script_run: Option<u64>,
}

impl CommandRefusalNotice {
    /// The notice of a rejected command result; `None` for an acceptance.
    #[must_use]
    pub fn from_result(result: &CommandResult) -> Option<Self> {
        match result {
            CommandResult::Rejected {
                id,
                code,
                message,
                fields,
                reason,
                ..
            } => Some(Self {
                command_id: id.clone(),
                code: code.clone(),
                message: message.clone(),
                reason: reason.clone(),
                issue: fields.first().map(|issue| issue.code.clone()),
                error: command_rejection_message(code, message, fields),
                script_run: None,
            }),
            CommandResult::Accepted { .. } => None,
        }
    }

    /// The notice of a refused command `payload`: a `script_run` notes the
    /// script it asked to run ([`Self::script_run`]).
    #[must_use]
    pub fn with_command(mut self, payload: &fm_protocol::CommandPayload) -> Self {
        if let fm_protocol::CommandPayload::RunScript { script } = payload {
            self.script_run = Some(*script);
        }
        self
    }

    /// The console's own wording of an untyped field issue, if it has one.
    fn issue_msg(&self) -> Option<Msg> {
        match self.issue.as_deref()? {
            "unsupported_scheme" => Some(Msg::RsnUnsupportedScheme),
            _ => None,
        }
    }

    /// Whether the console words this refusal itself (from a typed reason
    /// or a known field issue) rather than showing the worker's English.
    #[must_use]
    pub fn is_localized(&self) -> bool {
        self.reason.is_some() || self.issue_msg().is_some()
    }

    /// The refusal's toast: worded in the console language when it can be,
    /// else the worker's English error line.
    #[must_use]
    pub fn toast_text(&self, locale: Locale, view: Option<&ClientView>) -> String {
        if self.is_localized() {
            self.text(locale, view)
        } else {
            self.error.clone()
        }
    }

    /// What `error` holds beyond this refusal's own line: `None` when the
    /// error is not this refusal's at all, `Some(None)` when the refusal
    /// explains all of it, and `Some(Some(rest))` for the text joined onto
    /// it (a persistent error, a deferred-queue overflow).
    #[must_use]
    pub fn remainder_of(&self, error: &str) -> Option<Option<String>> {
        let line = self.error.as_str();
        if line.is_empty() {
            return None;
        }
        if error == line {
            return Some(None);
        }
        let parts = error.split("; ").collect::<Vec<_>>();
        let width = line.split("; ").count();
        let at = parts
            .windows(width)
            .position(|window| window.join("; ") == line)?;
        let rest = parts[..at]
            .iter()
            .chain(&parts[at + width..])
            .copied()
            .collect::<Vec<_>>()
            .join("; ");
        Some((!rest.is_empty()).then_some(rest))
    }

    /// The refusal in the console language, naming inputs from `view`.
    #[must_use]
    pub fn text(&self, locale: Locale, view: Option<&ClientView>) -> String {
        let names = |input: u128| {
            let input = InputId::new(NonZeroU128::new(input)?);
            let view = view?;
            view.inputs
                .iter()
                .position(|candidate| *candidate == input)
                .and_then(|index| view.input_names.get(index).cloned())
        };
        if self.reason.is_none()
            && let Some(msg) = self.issue_msg()
        {
            return locale.format(
                Msg::CommandRefused,
                &[("reason", Arg::Str(locale.text(msg)))],
            );
        }
        crate::i18n::command_refusal_text(locale, &self.message, self.reason.as_ref(), &names)
    }

    /// The stable code behind this refusal: the typed reason's kind, else
    /// the field issue's code, else the top-level rejection code.
    #[must_use]
    pub fn reason_code(&self) -> &str {
        match (&self.reason, self.issue.as_deref()) {
            (Some(reason), _) => reason.kind(),
            (None, Some(issue)) => issue,
            (None, None) => &self.code,
        }
    }
}

/// Formats a command rejection for the error toast.
///
/// Undo, redo, padlock, and input add/remove refusals carry a stable reason
/// code in their first field issue (`project_locked`, `input_locked`,
/// `nothing_to_undo`, `nothing_to_redo`, `history_conflict`, `history_drift`,
/// `input_in_use`, `duplicate_input`, `too_many_inputs`, `duplicate_name`,
/// `invalid_name`); the toast and status bar lead
/// with that code and an operator explanation. Other rejections keep the
/// generic `Command rejected (<code>): <message>` form.
#[must_use]
pub fn command_rejection_message(code: &str, message: &str, fields: &[FieldIssue]) -> String {
    let Some(issue) = fields.first() else {
        return format!("Command rejected ({code}): {message}");
    };
    let advice = match issue.code.as_str() {
        "project_locked" => "Unlock the padlock in the top bar to edit; switching still works.",
        "input_locked" => "This input's padlock blocks renaming, moving, and removing it.",
        "input_in_use" => "Take the input off air or out of its slot first.",
        "duplicate_input" => "Another input already has this id; try again.",
        "too_many_inputs" => "The show is at its input limit; remove an input first.",
        "duplicate_name" => "Another input already uses this name.",
        "invalid_name" => "Use a non-blank name of at most 128 bytes.",
        "nothing_to_undo" => "There is nothing left to undo.",
        "nothing_to_redo" => "There is nothing left to redo.",
        "history_conflict" => "Someone else edited first; their edit is next in the history.",
        "history_drift" => "The edited setting changed since; undo or redo it by hand.",
        _ => return format!("Command rejected ({code}): {message}"),
    };
    format!("Edit refused ({}): {} {advice}", issue.code, issue.message)
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        CommandPayload, EditHistoryStatus, EngineIdentity, FadeToBlackCurve, FadeToBlackPosition,
        FadeToBlackState, TransitionFavoriteStatus,
    };
    use fm_types::ProjectId;

    use super::*;
    use crate::i18n::Language;
    use crate::switching::{SessionPermissions, StudioConnectionStatus};
    use crate::{
        BusSelection, EditLocks, InputLifecycleStatus, ManualTransitionStatus, ProjectCursor,
        SwitcherState,
    };

    const HISTORY: EditHistoryStatus = EditHistoryStatus {
        undo_depth: 2,
        next_undo: Some(7),
        redo_depth: 1,
        next_redo: Some(8),
    };

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    #[allow(clippy::too_many_lines)] // one complete deterministic replicated view
    fn view(locks: EditLocks, history: EditHistoryStatus) -> ClientView {
        let inputs = vec![input(1), input(2)];
        let input_names = vec!["Camera".into(), "Slides".into()];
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
            edit_locks: locks,
            edit_history: history,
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

    fn ready_gate() -> ControlGate {
        ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        )
    }

    fn refused(
        id: &str,
        code: &str,
        message: &str,
        issue: Option<&str>,
        reason: Option<RefusalReason>,
    ) -> CommandRefusalNotice {
        CommandRefusalNotice::from_result(&CommandResult::Rejected {
            id: id.to_owned(),
            code: code.to_owned(),
            message: message.to_owned(),
            fields: issue
                .map(|issue| FieldIssue {
                    field: "url".to_owned(),
                    code: issue.to_owned(),
                    message: message.to_owned(),
                })
                .into_iter()
                .collect(),
            current_revision: 1,
            retryable: false,
            reason,
        })
        .unwrap()
    }

    #[test]
    fn history_actions_target_edits_and_explain_connection_permission_padlocks() {
        let available =
            edit_history_availability(ready_gate(), Some(&view(EditLocks::default(), HISTORY)));
        assert_eq!(
            (
                available.undo_expected_edit(),
                available.redo_expected_edit()
            ),
            (Some(7), Some(8))
        );
        assert!(available.undo.enabled() && available.undo.reason.is_empty());

        let empty = edit_history_availability(
            ready_gate(),
            Some(&view(EditLocks::default(), EditHistoryStatus::EMPTY)),
        );
        assert_eq!(empty.undo.reason, NOTHING_TO_UNDO_REASON);
        assert_eq!(empty.redo.reason, NOTHING_TO_REDO_REASON);
        assert_eq!(empty.undo_expected_edit(), None);

        let locked = edit_history_availability(
            ready_gate(),
            Some(&view(
                EditLocks {
                    project: true,
                    inputs: Vec::new(),
                },
                HISTORY,
            )),
        );
        assert_eq!(locked.undo.reason, PROJECT_LOCKED_REASON);
        assert_eq!(locked.redo.reason, PROJECT_LOCKED_REASON);
        assert!(locked.undo.locked && locked.redo.locked);
        assert_eq!(locked.redo_expected_edit(), None);

        // An input padlock does not block history; the server checks the
        // resolved edit against it.
        let input_locked = edit_history_availability(
            ready_gate(),
            Some(&view(
                EditLocks {
                    project: false,
                    inputs: vec![input(1)],
                },
                HISTORY,
            )),
        );
        assert!(input_locked.undo.enabled());

        let viewer = ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::none(),
        );
        let denied = edit_history_availability(viewer, Some(&view(EditLocks::default(), HISTORY)));
        assert_eq!(
            denied.undo.reason,
            "this session lacks the edit_project permission"
        );
        let offline = edit_history_availability(
            ControlGate::new(
                StudioConnectionStatus::Disconnected,
                false,
                SessionPermissions::all(),
            ),
            None,
        );
        assert_eq!(offline.undo.reason, "there is no control connection");
        assert_eq!(offline.redo.reason, "there is no control connection");
        let unsynchronized = edit_history_availability(
            ControlGate::new(
                StudioConnectionStatus::Ready,
                false,
                SessionPermissions::all(),
            ),
            None,
        );
        assert_eq!(
            unsynchronized.undo.reason,
            "project state is not synchronized yet"
        );
    }

    #[test]
    fn history_labels_and_hover_are_worded_per_language_and_depth() {
        let available =
            edit_history_availability(ready_gate(), Some(&view(EditLocks::default(), HISTORY)));
        assert_eq!(
            available
                .undo
                .menu_label(Locale::ENGLISH, HistoryVerb::Undo),
            "Undo edit at REV 7"
        );
        assert_eq!(
            available
                .redo
                .menu_label(Locale::ENGLISH, HistoryVerb::Redo),
            "Redo edit at REV 8"
        );
        assert_eq!(
            available
                .undo
                .hover(Locale::ENGLISH, HistoryVerb::Undo, UNDO_SHORTCUT),
            "Undo the project edit at REV 7  [Ctrl+Z]\n2 steps in the shared history"
        );
        assert!(
            available
                .redo
                .hover(Locale::ENGLISH, HistoryVerb::Redo, REDO_SHORTCUT)
                .ends_with("1 step in the shared history")
        );

        let locked = edit_history_availability(
            ready_gate(),
            Some(&view(
                EditLocks {
                    project: true,
                    inputs: Vec::new(),
                },
                HISTORY,
            )),
        );
        assert_eq!(
            locked.undo.menu_label(Locale::ENGLISH, HistoryVerb::Undo),
            "Undo"
        );
        assert_eq!(
            locked
                .undo
                .hover(Locale::ENGLISH, HistoryVerb::Undo, UNDO_SHORTCUT),
            "Undo  [Ctrl+Z]\n2 steps in the shared history\nUnavailable: the project is locked against edits"
        );

        let empty = edit_history_availability(
            ready_gate(),
            Some(&view(EditLocks::default(), EditHistoryStatus::EMPTY)),
        );
        assert!(
            empty
                .undo
                .hover(Locale::ENGLISH, HistoryVerb::Undo, UNDO_SHORTCUT)
                .contains("history empty")
        );

        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            available.undo.menu_label(spanish, HistoryVerb::Undo),
            "Deshacer edición en REV 7"
        );
        assert_eq!(
            available
                .undo
                .hover(spanish, HistoryVerb::Undo, UNDO_SHORTCUT),
            format!(
                "Deshacer la edición del proyecto en REV 7  [{}]\n2 pasos en el historial compartido",
                spanish.keys(UNDO_SHORTCUT)
            )
        );
        assert!(
            locked
                .redo
                .hover(spanish, HistoryVerb::Redo, REDO_SHORTCUT)
                .ends_with("No disponible: el proyecto está bloqueado contra ediciones")
        );
    }

    #[test]
    fn lock_summary_and_reasons_follow_project_and_input_padlocks() {
        let none = edit_lock_summary(Some(&view(EditLocks::default(), HISTORY)));
        assert!(!none.any());
        assert_eq!(none.bank_chip(Locale::ENGLISH), None);
        assert_eq!(none.detail(Locale::ENGLISH), "Project edits are unlocked.");

        let locked_view = view(
            EditLocks {
                project: false,
                inputs: vec![input(2)],
            },
            HISTORY,
        );
        let inputs = edit_lock_summary(Some(&locked_view));
        assert_eq!(inputs.locked_inputs, 1);
        assert_eq!(
            inputs.bank_chip(Locale::ENGLISH).as_deref(),
            Some("1 LOCKED")
        );
        assert_eq!(
            inputs.detail(Locale::ENGLISH),
            "Project edits are unlocked. 1 input is locked against rename, move, and removal."
        );
        assert_eq!(input_edit_lock_reason(Some(&locked_view), input(1)), None);
        assert_eq!(
            input_edit_lock_reason(Some(&locked_view), input(2)),
            Some(INPUT_LOCKED_REASON)
        );
        assert_eq!(stinger_edit_lock_reason(Some(&locked_view)), None);

        let project_view = view(
            EditLocks {
                project: true,
                inputs: vec![input(1), input(2)],
            },
            HISTORY,
        );
        let project = edit_lock_summary(Some(&project_view));
        assert!(project.any());
        assert_eq!(
            project.bank_chip(Locale::ENGLISH).as_deref(),
            Some("EDITS LOCKED")
        );
        assert!(
            project
                .detail(Locale::ENGLISH)
                .starts_with("Project edits are locked")
        );
        assert!(
            project
                .detail(Locale::ENGLISH)
                .ends_with("2 inputs are locked against rename, move, and removal.")
        );
        assert_eq!(
            stinger_edit_lock_reason(Some(&project_view)),
            Some(PROJECT_LOCKED_REASON)
        );
        assert_eq!(
            input_edit_lock_reason(Some(&project_view), input(1)),
            Some(PROJECT_LOCKED_REASON)
        );

        assert_eq!(edit_lock_summary(None), EditLockSummary::default());
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(inputs.bank_chip(spanish).as_deref(), Some("1 BLOQUEADA"));
        assert_eq!(
            inputs.detail(spanish),
            "Las ediciones del proyecto están desbloqueadas. 1 entrada está bloqueada contra cambio de nombre, movimiento y eliminación."
        );
    }

    #[test]
    fn padlock_toggle_reflects_lock_and_edit_project_permission() {
        let unlocked = padlock_toggle(ready_gate(), Some(&view(EditLocks::default(), HISTORY)));
        assert!(!unlocked.locked && unlocked.enabled);
        assert_eq!(unlocked.label(), "UNLOCKED");
        assert_eq!(unlocked.menu_label(), "Lock project edits");
        assert!(unlocked.reason.is_empty());

        let locked = padlock_toggle(
            ready_gate(),
            Some(&view(
                EditLocks {
                    project: true,
                    inputs: Vec::new(),
                },
                HISTORY,
            )),
        );
        assert!(locked.locked && locked.enabled);
        assert_eq!(locked.label(), "LOCKED");
        assert_eq!(locked.menu_label(), "Unlock project edits");

        let read_only = padlock_toggle(
            ControlGate::new(
                StudioConnectionStatus::Ready,
                true,
                SessionPermissions::none(),
            ),
            Some(&view(
                EditLocks {
                    project: true,
                    inputs: Vec::new(),
                },
                HISTORY,
            )),
        );
        assert!(read_only.locked && !read_only.enabled);
        assert_eq!(
            read_only.reason,
            "this session lacks the edit_project permission"
        );
    }

    #[test]
    fn lock_rejections_toast_with_their_stable_reason_code() {
        let issue = |code: &str, message: &str| FieldIssue {
            field: "edit_lock".into(),
            code: code.into(),
            message: message.into(),
        };
        let toast = command_rejection_message(
            "conflict",
            "the project is locked against edits",
            &[issue(
                "project_locked",
                "the project is locked against edits",
            )],
        );
        assert!(
            toast.starts_with("Edit refused (project_locked): the project is locked"),
            "{toast}"
        );
        assert!(toast.contains("Unlock the padlock"));
        for code in [
            "input_locked",
            "input_in_use",
            "duplicate_input",
            "too_many_inputs",
            "duplicate_name",
            "invalid_name",
            "nothing_to_undo",
            "nothing_to_redo",
            "history_conflict",
            "history_drift",
        ] {
            assert!(
                command_rejection_message("conflict", "m", &[issue(code, "m")])
                    .starts_with(&format!("Edit refused ({code}): m ")),
                "{code}"
            );
        }
        assert_eq!(
            command_rejection_message("stale_revision", "moved", &[issue("other", "x")]),
            "Command rejected (stale_revision): moved"
        );
        assert_eq!(
            command_rejection_message("invalid_command", "bad", &[]),
            "Command rejected (invalid_command): bad"
        );
    }

    #[test]
    fn refusal_notices_word_typed_reasons_track_scripts_and_explain_error_remainders() {
        assert_eq!(
            CommandRefusalNotice::from_result(&CommandResult::Accepted {
                id: "c-0".into(),
                revision: 1,
                scheduled_frame: None,
            }),
            None
        );
        let refusal = refused(
            "c-1",
            "conflict",
            "the project is locked against edits",
            Some("project_locked"),
            Some(RefusalReason::ProjectLocked),
        )
        .with_command(&CommandPayload::RunScript { script: 5 });
        assert_eq!(refusal.script_run, Some(5));
        assert!(refusal.is_localized());
        assert_eq!(refusal.reason_code(), "project_locked");
        assert_eq!(
            refusal.text(Locale::ENGLISH, None),
            "Command refused: The project is locked; unlock the padlock in the top bar to edit."
        );
        assert_eq!(
            refusal.toast_text(Locale::ENGLISH, None),
            "Command refused: The project is locked; unlock the padlock in the top bar to edit."
        );
        let spanish = Locale::new(Language::Spanish);
        assert!(
            refusal
                .toast_text(spanish, None)
                .starts_with("Comando rechazado:")
        );

        let scheme = refused(
            "c-2",
            "invalid_command",
            "unsupported scheme (allowed: rtsp, rtp, udp, tcp, http, https, hls, rtmp, rtmps, srt)",
            Some("unsupported_scheme"),
            None,
        );
        assert!(scheme.is_localized());
        assert_eq!(scheme.reason_code(), "unsupported_scheme");
        assert_eq!(
            scheme.text(Locale::ENGLISH, None),
            "Command refused: unsupported scheme (allowed: rtsp, rtp, udp, tcp, http, https, hls, rtmp, rtmps, srt)"
        );

        let untyped = refused("c-3", "internal", "a; b", None, None);
        assert!(!untyped.is_localized());
        assert_eq!(untyped.reason_code(), "internal");
        assert_eq!(untyped.toast_text(spanish, None), untyped.error);
        let line = untyped.error.clone();
        assert_eq!(untyped.remainder_of(&line), Some(None));
        assert_eq!(
            untyped.remainder_of(&format!("{line}; tail")),
            Some(Some("tail".to_owned()))
        );
        assert_eq!(
            untyped.remainder_of(&format!("head; {line}; tail")),
            Some(Some("head; tail".to_owned()))
        );
        assert_eq!(untyped.remainder_of("something else"), None);
    }
}
