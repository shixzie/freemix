//! Toolkit-free Scripts window draft, failure and last-run state machine.
//!
//! The Scripts window keeps a local draft in step with the replicated scripts,
//! remembers where this console's refused run stopped, and reports the latest
//! run once a newer accepted run supersedes the stop. These transitions are
//! pure state over replicated script records, so every shell follows the same
//! draft, echo and fault rules; drawing and shell intent mapping stay outside.

use std::collections::BTreeSet;

use fm_protocol::{CueListStatus, ScriptFailureKind, ScriptRunStatus, ScriptStatus, WireCueAction};

use crate::ProjectState;
use crate::ScriptRunReport;
use crate::i18n::{Arg, Locale, Msg};
use crate::script_workflow::{ScriptDraft, ScriptRunTable};

/// Refusal identifiers remembered so each is read once.
const SEEN_REFUSALS: usize = 32;

/// Where a refused run stopped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunFailure {
    pub script: u64,
    pub failure: ScriptFailureKind,
    pub line: u32,
    pub column: u32,
    /// The script's replicated last run when the refusal arrived: a later
    /// accepted run (from any console or a cue) supersedes the stop.
    pub since: Option<ScriptRunReport>,
    /// Why the server refused the run, from its English refusal text (for
    /// a refused action, the action's own refusal), when it says.
    pub detail: Option<String>,
}

/// What the window reports about a script's last run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LastRun {
    /// A run this console asked for stopped here.
    Stopped(RunFailure),
    /// The last accepted run, direct or by a cue's script step.
    Ran(ScriptRunReport),
}

/// The window's open state and the draft being edited.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScriptWindowState {
    pub open: bool,
    /// The script the draft edits; a new script's id until it is saved.
    pub selected: Option<u64>,
    /// The active runs the "Stop selected runs" button acts on.
    pub selected_runs: BTreeSet<u64>,
    pub name: String,
    pub source: String,
    /// The replicated name and text the draft was loaded from (`None` for
    /// a new script), so an unchanged draft follows the project.
    loaded: Option<(String, String)>,
    pub failure: Option<RunFailure>,
    seen_refusals: Vec<String>,
}

impl ScriptWindowState {
    /// Opens the window on `script` (or a new draft for a project without
    /// scripts).
    pub fn select(&mut self, scripts: &[ScriptStatus], script: Option<u64>) {
        let found = script.and_then(|id| scripts.iter().find(|candidate| candidate.id == id));
        if let Some(found) = found {
            self.selected = Some(found.id);
            self.name.clone_from(&found.spec.name);
            self.source.clone_from(&found.spec.source);
            self.loaded = Some((found.spec.name.clone(), found.spec.source.clone()));
        } else {
            self.selected = None;
            self.name.clear();
            self.source.clear();
            self.loaded = None;
        }
    }

    /// Starts a new, empty draft under the next free id (the lowest free
    /// one once the largest id is taken).
    pub fn new_draft(&mut self, l: Locale, scripts: &[ScriptStatus]) {
        let taken = |id: u64| scripts.iter().any(|script| script.id == id);
        let next = scripts
            .iter()
            .map(|script| script.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .or_else(|| (1..=u64::MAX).find(|id| !taken(*id)))
            .unwrap_or(1);
        self.selected = Some(next);
        self.name = l.format(Msg::IdKindScript, &[("id", Arg::Plain(next))]);
        self.source.clear();
        self.loaded = None;
    }

    /// Whether the draft differs from what it was loaded from.
    #[must_use]
    pub fn dirty(&self) -> bool {
        self.loaded.as_ref() != Some(&(self.name.clone(), self.source.clone()))
    }

    /// The toolkit-free draft of the selected script, for resolving a run.
    #[must_use]
    pub fn workflow_draft(&self, scripts: &[ScriptStatus]) -> Option<ScriptDraft> {
        let script = self.selected?;
        let mut draft = match scripts.iter().find(|found| found.id == script) {
            Some(found) if self.loaded.is_some() => ScriptDraft::from_status(found),
            _ => ScriptDraft::new(script),
        };
        draft.name.clone_from(&self.name);
        draft.source.clone_from(&self.source);
        Some(draft)
    }

    /// Keeps the draft in step with the replicated scripts: an unchanged
    /// draft follows its script, a removed one moves to the first script,
    /// and a just-saved new script becomes the loaded one.
    pub fn follow(&mut self, scripts: &[ScriptStatus]) {
        let Some(id) = self.selected else {
            if let Some(first) = scripts.first() {
                self.select(scripts, Some(first.id));
            }
            return;
        };
        let replicated = scripts
            .iter()
            .find(|script| script.id == id)
            .map(|script| (script.spec.name.clone(), script.spec.source.clone()));
        if self.loaded == replicated {
            return;
        }
        match (&self.loaded, replicated) {
            // The draft's script is gone: removed here or elsewhere.
            (Some(_), None) => {
                let first = scripts.first().map(|script| script.id);
                self.select(scripts, first);
            }
            // A saved draft (new or edited) lands once its echo arrives.
            (_, Some(replicated)) if replicated == (self.name.clone(), self.source.clone()) => {
                self.loaded = Some(replicated);
                self.forget_failure(id);
            }
            // An unchanged draft follows its script.
            (Some(_), Some(_)) if !self.dirty() => {
                self.select(scripts, Some(id));
                self.forget_failure(id);
            }
            _ => {}
        }
    }

    /// Records one refusal command id and reports whether it is new, keeping
    /// only the newest [`SEEN_REFUSALS`] identifiers.
    #[must_use]
    pub fn note_refusal(&mut self, command_id: &str) -> bool {
        if self.seen_refusals.iter().any(|seen| seen == command_id) {
            return false;
        }
        if self.seen_refusals.len() == SEEN_REFUSALS {
            self.seen_refusals.remove(0);
        }
        self.seen_refusals.push(command_id.to_owned());
        true
    }

    /// Drops a stop that a later accepted run of its script superseded
    /// (Protocol 2.61: a cue's script step counts), so the editor no longer
    /// marks its line.
    pub fn forget_superseded_failure_with(
        &mut self,
        replicated_run: impl Fn(u64) -> Option<ScriptRunReport>,
    ) {
        if let Some(failure) = &self.failure
            && replicated_run(failure.script) != failure.since
        {
            self.failure = None;
        }
    }

    /// Drops where `script`'s last run stopped once its saved text changes,
    /// so the editor never marks a line of a text that did not run.
    fn forget_failure(&mut self, script: u64) {
        if self
            .failure
            .as_ref()
            .is_some_and(|failure| failure.script == script)
        {
            self.failure = None;
        }
    }
}

/// What the window reports about `script`'s last run: where a run this
/// console asked for stopped, unless an accepted run came since, else the
/// last accepted run.
#[must_use]
pub fn last_run(
    window: &ScriptWindowState,
    ran: Option<ScriptRunReport>,
    script: u64,
) -> Option<LastRun> {
    window
        .failure
        .clone()
        .filter(|failure| failure.script == script && failure.since == ran)
        .map(LastRun::Stopped)
        .or_else(|| ran.map(LastRun::Ran))
}

/// Script `script`'s replicated run state (Protocol 2.62).
#[must_use]
pub fn run_status(project: Option<&ProjectState>, script: u64) -> ScriptRunStatus {
    project.map_or(ScriptRunStatus::Idle, |project| {
        project.script_run_status(script)
    })
}

/// Every script run that waits or failed, in run order (Protocol 2.69).
#[must_use]
pub fn active_runs(table: &ScriptRunTable) -> Vec<(u64, ScriptRunStatus)> {
    table.active_runs()
}

/// Whether script `script`'s run is paused at a wait.
#[must_use]
pub fn paused(table: &ScriptRunTable, script: u64) -> bool {
    matches!(table.status(script), ScriptRunStatus::Waiting { .. })
}

/// How many script runs are paused at a wait.
#[must_use]
pub fn paused_count(table: &ScriptRunTable) -> usize {
    table.waiting_count()
}

/// The replicated scripts, empty before a snapshot.
#[must_use]
pub fn replicated_scripts(project: Option<&ProjectState>) -> &[ScriptStatus] {
    project.map_or(&[][..], ProjectState::scripts)
}

/// Whether a cue list runs script `script` (Protocol 2.60): the authority
/// refuses to remove it.
#[must_use]
pub fn run_by_cue(cue_lists: &[CueListStatus], script: u64) -> bool {
    cue_lists
        .iter()
        .flat_map(|list| &list.spec.cues)
        .flat_map(|cue| &cue.actions)
        .any(|action| matches!(action, WireCueAction::RunScript { script: run } if *run == script))
}

#[cfg(test)]
mod tests {
    use fm_protocol::ScriptSpec;

    use super::*;

    fn script(id: u64, source: &str) -> ScriptStatus {
        ScriptStatus {
            id,
            spec: ScriptSpec {
                name: format!("Script {id}"),
                source: source.into(),
            },
            source_hidden: false,
        }
    }

    #[test]
    fn an_unchanged_draft_follows_its_script_and_an_edited_one_does_not() {
        let mut window = ScriptWindowState::default();
        let mut scripts = vec![script(1, "cut 2"), script(2, "cut 1")];
        window.follow(&scripts);
        assert_eq!(
            (window.selected, window.source.as_str()),
            (Some(1), "cut 2")
        );
        assert!(!window.dirty());

        // Changed elsewhere: the unchanged draft follows.
        scripts[0].spec.source = "cut 3".into();
        window.follow(&scripts);
        assert_eq!(window.source, "cut 3");

        // Edited here: the draft is kept.
        window.source = "preview 2".into();
        scripts[0].spec.source = "cut 4".into();
        window.follow(&scripts);
        assert_eq!(window.source, "preview 2");
        assert!(window.dirty());

        // Removed: the window moves to the first script left.
        scripts.remove(0);
        window.follow(&scripts);
        assert_eq!(window.selected, Some(2));
    }

    /// Script ids are any nonzero u64 a client chose: after `u64::MAX` a
    /// new draft takes the lowest free id instead of overflowing.
    #[test]
    fn a_new_draft_after_the_largest_id_takes_the_lowest_free_one() {
        let mut window = ScriptWindowState::default();
        let scripts = vec![script(1, "cut 2"), script(u64::MAX, "cut 3")];
        window.new_draft(Locale::ENGLISH, &scripts);
        assert_eq!(
            (window.selected, window.name.as_str()),
            (Some(2), "Script 2")
        );
    }

    #[test]
    fn a_new_draft_takes_the_next_id_and_lands_with_its_echo() {
        let mut window = ScriptWindowState::default();
        let mut scripts = vec![script(4, "cut 2")];
        window.new_draft(Locale::ENGLISH, &scripts);
        assert_eq!(
            (window.selected, window.name.as_str()),
            (Some(5), "Script 5")
        );
        assert!(window.dirty());
        window.source = "cut 1".into();
        window.follow(&scripts);
        assert_eq!(window.selected, Some(5));
        scripts.push(script(5, "cut 1"));
        window.follow(&scripts);
        assert!(!window.dirty());
    }

    #[test]
    fn a_saved_edit_lands_with_its_echo_and_forgets_the_old_stop() {
        let mut window = ScriptWindowState::default();
        let mut scripts = vec![script(1, "preview 2\ncut 9")];
        window.follow(&scripts);
        window.failure = Some(RunFailure {
            script: 1,
            failure: ScriptFailureKind::Refused,
            line: 2,
            column: 1,
            since: None,
            detail: None,
        });
        window.source = "preview 2\ncut 2".into();
        assert!(window.dirty());
        // Saved: the echo replaces the script.
        scripts[0].spec.source = "preview 2\ncut 2".into();
        window.follow(&scripts);
        assert!(!window.dirty());
        assert_eq!(window.failure, None);

        // Edited elsewhere while unchanged here: the stop line goes too.
        window.failure = Some(RunFailure {
            script: 1,
            failure: ScriptFailureKind::Refused,
            line: 2,
            column: 1,
            since: None,
            detail: None,
        });
        scripts[0].spec.source = "cut 3".into();
        window.follow(&scripts);
        assert_eq!(window.source, "cut 3");
        assert_eq!(window.failure, None);

        // An unrelated echo keeps the stop line.
        window.failure = Some(RunFailure {
            script: 1,
            failure: ScriptFailureKind::Refused,
            line: 1,
            column: 1,
            since: None,
            detail: None,
        });
        scripts.push(script(2, "cut 1"));
        window.follow(&scripts);
        assert!(window.failure.is_some());
    }

    #[test]
    fn last_run_prefers_newer_reports_and_matching_stops() {
        let report = ScriptRunReport {
            script: 1,
            frame: 120,
            actions: 3,
            instructions: 7,
            cue_list: Some(1),
        };
        let mut window = ScriptWindowState::default();
        assert_eq!(
            last_run(&window, Some(report), 1),
            Some(LastRun::Ran(report))
        );
        assert_eq!(last_run(&window, None, 1), None);

        let stopped = RunFailure {
            script: 1,
            failure: ScriptFailureKind::Refused,
            line: 2,
            column: 1,
            since: None,
            detail: None,
        };
        window.failure = Some(stopped.clone());
        // A run accepted since the refusal supersedes the stop.
        assert_eq!(
            last_run(&window, Some(report), 1),
            Some(LastRun::Ran(report))
        );
        // A stop noted after the run stands until the next run.
        let latest = RunFailure {
            since: Some(report),
            ..stopped
        };
        window.failure = Some(latest.clone());
        assert_eq!(
            last_run(&window, Some(report), 1),
            Some(LastRun::Stopped(latest))
        );
        window.forget_superseded_failure_with(|script| (script == 1).then_some(report));
        assert!(window.failure.is_some());
        window.forget_superseded_failure_with(|script| {
            (script == 1).then_some(ScriptRunReport {
                frame: 140,
                ..report
            })
        });
        assert_eq!(window.failure, None);
    }

    #[test]
    fn note_refusal_reads_each_id_once_and_keeps_the_newest() {
        let mut window = ScriptWindowState::default();
        assert!(window.note_refusal("c1"));
        assert!(!window.note_refusal("c1"));
        for index in 2..=(SEEN_REFUSALS + 1) {
            assert!(window.note_refusal(&format!("c{index}")));
        }
        assert_eq!(window.seen_refusals.len(), SEEN_REFUSALS);
        // The oldest identifier fell out, so a repeat is new again.
        assert!(window.note_refusal("c1"));
        assert!(!window.note_refusal("c1"));
    }
    #[test]
    fn run_state_queries_reduce_run_tables_and_cue_lists() {
        let table = ScriptRunTable::from_entries([
            (
                7,
                ScriptRunStatus::Waiting {
                    run: 7,
                    started_frame: 10,
                    due_frame: 20,
                    waits: 1,
                    wait_frames: 10,
                    line: 1,
                },
            ),
            (
                8,
                ScriptRunStatus::Faulted {
                    run: 8,
                    frame: 30,
                    failure: ScriptFailureKind::Refused,
                    line: 2,
                    column: 1,
                    detail: fm_protocol::FaultDetail {
                        reason: None,
                        message: "refused".into(),
                    },
                },
            ),
        ]);
        let active = active_runs(&table);
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].0, 7);
        assert_eq!(active[1].0, 8);
        assert!(paused(&table, 7));
        assert!(!paused(&table, 8));
        assert!(!paused(&table, 9));
        assert_eq!(paused_count(&table), 1);
        assert_eq!(run_status(None, 1), ScriptRunStatus::Idle);
        assert!(replicated_scripts(None).is_empty());
        let cue_lists = [CueListStatus {
            id: 1,
            spec: fm_protocol::CueListSpec {
                name: "List".into(),
                cues: vec![fm_protocol::WireCue {
                    id: 1,
                    name: "Run".into(),
                    auto_follow: false,
                    actions: vec![WireCueAction::RunScript { script: 5 }],
                }],
            },
            state: fm_protocol::CueRunStatus::default(),
        }];
        assert!(run_by_cue(&cue_lists, 5));
        assert!(!run_by_cue(&cue_lists, 6));
        assert!(!run_by_cue(&[], 5));
    }
}
