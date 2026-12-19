//! Toolkit-free Titles panel state.
//!
//! The panel owns its editor, selected title, preview, focus/animation flags
//! and row/cursor/crawl/scoreboard drafts here so any shell keeps the same
//! local editing state while drawing, commands and worker replies stay in
//! the host shell.

use fm_protocol::ScoreboardClockFormat;
use fm_types::InputId;

use crate::title_draft_workflow::CrawlConfigDraft;
use crate::title_editor::{TitleEditor, TitlePreview};

/// The title editor and the panel's local selection and drafts.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TitlesPanel {
    pub editor: TitleEditor,
    pub selected: Option<InputId>,
    /// The values the last preview armed, shown while they stay armed.
    pub preview: Option<TitlePreview>,
    /// Move keyboard focus to the editor's first field on the next draw,
    /// after a title row was selected.
    pub focus_field: bool,
    /// The title whose `Animate…` key or menu item was chosen this frame.
    pub animate: Option<InputId>,
    /// The engine frame of the newest `title_phases` record and the host
    /// time it was first drawn, so the timeline playhead runs on between
    /// records (Protocol 2.90).
    pub phases_seen: Option<(u64, OrderedTime)>,
    /// The title data row being authored (GX-005).
    pub row_draft: String,
    pub row_preview: Option<String>,
    pub row_keep_live: bool,
    /// The multi-row draft for the title row-cursor editor (GX-005).
    pub cursor_draft: String,
    pub cursor_edge_wrap: bool,
    pub cursor_select_key: String,
    pub cursor_select_value: String,
    pub crawl_draft: String,
    pub crawl_document_draft: String,
    pub crawl_config: Option<CrawlConfigDraft>,
    pub crawl_loaded: Option<(InputId, String)>,
    pub scoreboard_loaded: Option<(InputId, String, u64)>,
    pub home_name: String,
    pub home_abbreviation: String,
    pub home_player: String,
    pub away_name: String,
    pub away_abbreviation: String,
    pub away_player: String,
    pub clock_ms_draft: String,
    pub shot_clock_ms_draft: String,
    pub home_roster_add: String,
    pub away_roster_add: String,
    pub shot_clock_duration_draft: String,
    pub clock_format: ScoreboardClockFormat,
    pub shot_clock_format: ScoreboardClockFormat,
    pub home_roster_number: String,
    pub away_roster_number: String,
}

impl TitlesPanel {
    /// The selected title, if any.
    #[must_use]
    pub const fn selected(&self) -> Option<InputId> {
        self.selected
    }

    /// The title the operator asked to animate this frame, if any.
    pub fn take_animate_request(&mut self) -> Option<InputId> {
        self.animate.take()
    }
}

/// A host time in seconds, compared bit for bit (the panel is `Eq`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OrderedTime(pub f64);

impl Eq for OrderedTime {}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use super::*;

    #[test]
    fn titles_panel_starts_empty_and_consumes_animation_requests() {
        let mut panel = TitlesPanel::default();
        assert_eq!(panel.selected(), None);
        assert_eq!(panel.take_animate_request(), None);
        assert!(panel.row_draft.is_empty());
        assert!(panel.crawl_config.is_none());
        assert_eq!(panel.clock_format, ScoreboardClockFormat::default());
        let title = InputId::new(NonZeroU128::new(7).unwrap());
        panel.selected = Some(title);
        panel.animate = Some(title);
        assert_eq!(panel.selected(), Some(title));
        assert_eq!(panel.take_animate_request(), Some(title));
        assert_eq!(panel.take_animate_request(), None);
    }
}
