//! Toolkit-free Cues tab local state.
//!
//! The Cues tab owns its selected/expanded list and cue ids, working list
//! draft and arm-delay text, and the anchor for an armed GO's countdown here
//! so any shell follows the same replicated draft and frame timing while
//! drawing, command gating and worker dispatch stay in the host shell.

use std::time::Instant;

use fm_protocol::CueListStatus;
use fm_types::FrameRate;

use crate::ProjectState;
use crate::cue_workflow::{CueIntent, CueListDraft};
use crate::playlist_workflow::estimated_frame;

/// The arm delay a fresh panel offers: one minute.
pub const DEFAULT_ARM_DELAY: &str = "1:00";

/// The Cues tab's local state.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CuePanel {
    pub selected: Option<u64>,
    /// The cue whose actions are shown.
    pub expanded: Option<u64>,
    pub draft: Option<CueListDraft>,
    /// The arm delay as typed (Protocol 2.64); `None` until the arm row is
    /// first drawn, which offers [`DEFAULT_ARM_DELAY`]. An emptied field
    /// stays empty while the operator types a new delay.
    pub arm_delay: Option<String>,
    /// The newest cue frame seen and when it arrived, for the armed GO's
    /// countdown.
    clock: Option<(u64, Instant)>,
}

impl CuePanel {
    /// The list the tab shows: the selected one while it exists, else the
    /// first.
    #[must_use]
    pub fn shown<'a>(&self, project: &'a ProjectState) -> Option<&'a CueListStatus> {
        let lists = project.cue_lists();
        self.selected
            .and_then(|id| lists.iter().find(|list| list.id == id))
            .or_else(|| lists.first())
    }

    /// Shows list `list` (for tests and fixtures).
    pub fn select(&mut self, list: u64, expanded: Option<u64>) {
        self.selected = Some(list);
        self.expanded = expanded;
    }

    /// Re-anchors the armed GO's countdown when a newer cue frame arrives.
    /// Called every frame, whichever tab is shown, so the anchor is the
    /// moment the frame arrived, not when the Cues tab was next drawn.
    pub fn sync_frame(&mut self, frame: Option<u64>, now: Instant) {
        let Some(frame) = frame else {
            self.clock = None;
            return;
        };
        if self.clock.is_none_or(|(seen, _)| seen != frame) {
            self.clock = Some((frame, now));
        }
    }

    /// The engine frame at `now`, extrapolated at `rate` from the newest
    /// cue frame seen.
    #[must_use]
    pub fn now_frame(&self, rate: FrameRate, now: Instant) -> Option<u64> {
        self.clock
            .map(|(seen, at)| estimated_frame(seen, now.saturating_duration_since(at), rate))
    }

    /// Keeps the working copy in step with the replicated list. The echo of
    /// an edit this console sent keeps the copy (and any later edits in it);
    /// any other change to the replicated list, or a sent edit that resolved
    /// without an echo (`pending` is whether this session still awaits
    /// command results), takes a fresh copy, so a refused edit snaps back.
    pub fn sync_draft(&mut self, list: &CueListStatus, pending: bool) {
        match self.draft.as_mut() {
            Some(draft) => {
                draft.sync(list, pending);
            }
            None => self.draft = Some(CueListDraft::new(list)),
        }
    }

    /// The edit that sends the working copy, unless it holds nothing new
    /// or would take Program twice on one frame (the rows say why and the
    /// copy stays drafted until it is fixed).
    pub fn commit_draft(&mut self) -> Option<CueIntent> {
        self.draft.as_mut()?.commit()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use fm_protocol::{CueListSpec, CueRunStatus};

    use super::*;

    fn status(id: u64, name: &str) -> CueListStatus {
        CueListStatus {
            id,
            spec: CueListSpec {
                name: name.into(),
                cues: Vec::new(),
            },
            state: CueRunStatus::default(),
        }
    }

    #[test]
    fn cues_panel_selects_and_keeps_its_draft_across_echoes_and_refusal() {
        let mut panel = CuePanel::default();
        assert_eq!(panel.selected, None);
        assert_eq!(panel.expanded, None);
        assert!(panel.arm_delay.is_none());
        panel.select(3, Some(9));
        assert_eq!(panel.selected, Some(3));
        assert_eq!(panel.expanded, Some(9));

        panel.sync_draft(&status(1, "Show"), false);
        panel.draft.as_mut().unwrap().spec.name = "One".into();
        assert!(matches!(
            panel.commit_draft(),
            Some(CueIntent::Set { list: 1, spec }) if spec.name == "One"
        ));
        assert_eq!(panel.commit_draft(), None);
        panel.sync_draft(&status(1, "Show"), true);
        assert_eq!(panel.draft.as_ref().unwrap().spec.name, "One");
        panel.sync_draft(&status(1, "Show"), false);
        assert_eq!(panel.draft.as_ref().unwrap().spec.name, "Show");
    }

    #[test]
    fn cue_frame_anchors_countdown_on_arrival_and_clears_without_a_frame() {
        let mut panel = CuePanel::default();
        let rate = FrameRate::new(25, 1).unwrap();
        let arrived = Instant::now();
        panel.sync_frame(Some(100), arrived);
        let later = arrived + Duration::from_secs(10);
        panel.sync_frame(Some(100), later);
        assert_eq!(
            panel.now_frame(rate, later),
            Some(estimated_frame(100, Duration::from_secs(10), rate))
        );
        panel.sync_frame(Some(160), later);
        assert_eq!(panel.now_frame(rate, later), Some(160));
        panel.sync_frame(None, later);
        assert_eq!(panel.now_frame(rate, later), None);
    }
}
