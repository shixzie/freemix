//! Titles side tab: the operator's title editor.
//!
//! The panel owns the transport-free [`TitleEditor`]. Drafts are local
//! keystroke state, so they live on the UI thread and stay responsive while
//! the Studio worker waits on the network. The worker owns the protocol
//! bridge: a requested [`TitleCommand`] leaves as [`StudioIntent::Title`],
//! and the worker's answers come back as [`TitleUpdate`]s in
//! [`StudioUiState::title_updates`], which the host hands to
//! [`crate::StudioShell::receive_title_updates`] exactly once. Every frame
//! then syncs the editor with the replicated [`StudioUiState::project_state`].
//!
//! Field types, blocked reasons, rejections, field errors, and operation
//! labels are worded here from the console catalog; the model's `Display`
//! text is never shown.

use core::fmt::Write as _;

use egui::{
    Button, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Response, RichText, Sense,
    Stroke, StrokeKind, TextEdit, Ui, Vec2, pos2,
};
use fm_protocol::{TitleFieldValue, WireTitleFieldId};
use fm_types::InputId;
use fm_ui_model::title_editor::{
    FieldError, FieldPresentation, FieldType, PreviewSource, TitleAccess, TitleBlocked,
    TitleEditor, TitleEditorPresentation, TitleListEntry, TitleNotice, TitleOperation,
    TitlePreview, TitleRejection, TitleReply, format_field_value, parse_field_input,
};
use fm_ui_model::title_workflow::{TitleGate, TitleIntent, TitleRefusal, TitleState};
use fm_ui_model::{ClientView, ControlPermission};

use crate::gating::Hint;
use crate::l10n::{self, Arg, Locale, Msg};
use crate::monitors::label_for_input;
use crate::theme::{
    ACCENT_FILL, AMBER, AMBER_FILL, ERROR, MONITOR_BLACK, PROGRAM, PROGRAM_FILL, Tone,
    accent_color, border_color, border_strong_color, caption, elided, empty_state, field_label,
    graphite_color, mono, muted_color, paint_lamp, raised_color, status_chip_painted, text_color,
    text_dim_color, widget_hover_color,
};
use crate::{StudioIntent, StudioUiState};

/// A title-editor outcome the Studio worker relays to the UI-owned editor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TitleUpdate {
    /// The authority answered a title command; apply it to the editor.
    Reply(TitleReply),
    /// The command's result will never arrive (not sent, connection lost,
    /// or terminally uncertain); unblock the title and keep its drafts.
    Abandoned { request: u64 },
}

impl TitleUpdate {
    /// The editor request this update answers.
    #[must_use]
    pub const fn request(&self) -> u64 {
        match self {
            Self::Reply(reply) => reply.request(),
            Self::Abandoned { request } => *request,
        }
    }
}

/// The title editor and the panel's local selection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct TitlesPanel {
    editor: TitleEditor,
    selected: Option<InputId>,
    /// The values the last preview armed, shown while they stay armed.
    preview: Option<TitlePreview>,
    /// Move keyboard focus to the editor's first field on the next draw,
    /// after a title row was selected.
    focus_field: bool,
    /// The title whose `Animate…` key or menu item was chosen this frame.
    animate: Option<InputId>,
    /// The engine frame of the newest `title_phases` record and the egui
    /// time it was first drawn, so the timeline playhead runs on between
    /// records (Protocol 2.90).
    phases_seen: Option<(u64, OrderedTime)>,
    /// The title data row being authored (GX-005).
    row_draft: String,
    row_preview: Option<String>,
    row_keep_live: bool,
    /// The multi-row draft for the title row-cursor editor (GX-005).
    cursor_draft: String,
    cursor_edge_wrap: bool,
    cursor_select_key: String,
    cursor_select_value: String,
    crawl_draft: String,
    crawl_document_draft: String,
    crawl_config: Option<CrawlConfigDraft>,
    crawl_loaded: Option<(InputId, String)>,
    scoreboard_loaded: Option<(InputId, String, u64)>,
    home_name: String,
    home_abbreviation: String,
    home_player: String,
    away_name: String,
    away_abbreviation: String,
    away_player: String,
    clock_ms_draft: String,
    shot_clock_ms_draft: String,
    home_roster_add: String,
    away_roster_add: String,
    shot_clock_duration_draft: String,
    clock_format: fm_protocol::ScoreboardClockFormat,
    shot_clock_format: fm_protocol::ScoreboardClockFormat,
    home_roster_number: String,
    away_roster_number: String,
}

/// An egui time in seconds, compared bit for bit (the panel is `Eq`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct OrderedTime(f64);

impl Eq for OrderedTime {}

/// One crawl mode token the structured crawl editor writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CrawlModeDraft {
    Crawl,
    CrawlRight,
    Roll,
    RollDown,
}

impl CrawlModeDraft {
    const ALL: [Self; 4] = [Self::Crawl, Self::CrawlRight, Self::Roll, Self::RollDown];

    const fn token(self) -> &'static str {
        match self {
            Self::Crawl => "crawl",
            Self::CrawlRight => "crawl_right",
            Self::Roll => "roll",
            Self::RollDown => "roll_down",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.token() == token)
    }
}

/// One alignment token the structured crawl editor writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CrawlAlignmentDraft {
    Start,
    Center,
    End,
}

impl CrawlAlignmentDraft {
    const ALL: [Self; 3] = [Self::Start, Self::Center, Self::End];

    const fn token(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Center => "center",
            Self::End => "end",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.token() == token)
    }
}

/// The configuration lines of a canonical crawl document, with the document's
/// item section kept verbatim so structured edits preserve item text, fill,
/// and logo styles.
#[derive(Clone, Debug, Eq, PartialEq)]
struct CrawlConfigDraft {
    mode: CrawlModeDraft,
    bounds_x: i32,
    bounds_y: i32,
    bounds_width: u32,
    bounds_height: u32,
    speed_pixels: u32,
    speed_seconds: u32,
    frame_rate_numerator: u32,
    frame_rate_denominator: u32,
    start_frame: u64,
    separator: String,
    gap_px: u32,
    font_family: String,
    font_size_px: u32,
    fill: String,
    background: String,
    opacity: u8,
    horizontal: CrawlAlignmentDraft,
    vertical: CrawlAlignmentDraft,
    items_section: String,
}

fn encode_crawl_text(text: &str) -> String {
    let mut output = String::from("x");
    for byte in text.bytes() {
        let _ = write!(&mut output, "{byte:02x}");
    }
    output
}

fn decode_crawl_text(token: &str) -> Option<String> {
    let hex = token.strip_prefix('x')?;
    if hex.len() % 2 != 0 {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().chunks(2) {
        let pair = core::str::from_utf8(chunk).ok()?;
        bytes.push(u8::from_str_radix(pair, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

fn is_crawl_color(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() == 9 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

fn is_crawl_background(token: &str) -> bool {
    token == "none" || is_crawl_color(token)
}

fn single_crawl_field<'a>(values: &[&'a str]) -> Option<&'a str> {
    (values.len() == 1).then_some(values[0])
}

impl CrawlConfigDraft {
    fn parse(document: &str) -> Option<Self> {
        let lines: Vec<&str> = document.lines().collect();
        if lines.len() < 14 || lines[0] != "freemix-crawl 1" {
            return None;
        }
        let fields = |index: usize, key: &str| {
            lines
                .get(index)?
                .strip_prefix(key)
                .map(|rest| rest.split(' ').collect::<Vec<_>>())
        };
        let mode = CrawlModeDraft::from_token(single_crawl_field(&fields(1, "mode ")?)?)?;
        let bounds = fields(2, "bounds ")?;
        if bounds.len() != 4 {
            return None;
        }
        let speed = fields(3, "speed ")?;
        if speed.len() != 2 {
            return None;
        }
        let frame_rate = fields(4, "frame_rate ")?;
        if frame_rate.len() != 2 {
            return None;
        }
        let start_frame = single_crawl_field(&fields(5, "start_frame ")?)?
            .parse()
            .ok()?;
        let separator = decode_crawl_text(single_crawl_field(&fields(6, "separator ")?)?)?;
        let gap_px = single_crawl_field(&fields(7, "gap ")?)?.parse().ok()?;
        let font = fields(8, "font ")?;
        if font.len() != 2 {
            return None;
        }
        let fill = single_crawl_field(&fields(9, "fill ")?)?;
        if !is_crawl_color(fill) {
            return None;
        }
        let background = single_crawl_field(&fields(10, "background ")?)?;
        if !is_crawl_background(background) {
            return None;
        }
        let opacity = single_crawl_field(&fields(11, "opacity ")?)?.parse().ok()?;
        let alignment = fields(12, "alignment ")?;
        if alignment.len() != 2 {
            return None;
        }
        if !lines[13].starts_with("items ") {
            return None;
        }
        Some(Self {
            mode,
            bounds_x: bounds[0].parse().ok()?,
            bounds_y: bounds[1].parse().ok()?,
            bounds_width: bounds[2].parse().ok()?,
            bounds_height: bounds[3].parse().ok()?,
            speed_pixels: speed[0].parse().ok()?,
            speed_seconds: speed[1].parse().ok()?,
            frame_rate_numerator: frame_rate[0].parse().ok()?,
            frame_rate_denominator: frame_rate[1].parse().ok()?,
            start_frame,
            separator,
            gap_px,
            font_family: decode_crawl_text(font[0])?,
            font_size_px: font[1].parse().ok()?,
            fill: fill.to_owned(),
            background: background.to_owned(),
            opacity,
            horizontal: CrawlAlignmentDraft::from_token(alignment[0])?,
            vertical: CrawlAlignmentDraft::from_token(alignment[1])?,
            items_section: lines[13..].join("\n"),
        })
    }

    fn to_document(&self) -> Option<String> {
        if self.speed_pixels == 0
            || self.speed_seconds == 0
            || self.frame_rate_numerator == 0
            || self.frame_rate_denominator == 0
            || !is_crawl_color(&self.fill)
            || !is_crawl_background(&self.background)
            || !self.items_section.starts_with("items ")
        {
            return None;
        }
        let mut document = String::new();
        let _ = writeln!(document, "freemix-crawl 1");
        let _ = writeln!(document, "mode {}", self.mode.token());
        let _ = writeln!(
            document,
            "bounds {} {} {} {}",
            self.bounds_x, self.bounds_y, self.bounds_width, self.bounds_height
        );
        let _ = writeln!(
            document,
            "speed {} {}",
            self.speed_pixels, self.speed_seconds
        );
        let _ = writeln!(
            document,
            "frame_rate {} {}",
            self.frame_rate_numerator, self.frame_rate_denominator
        );
        let _ = writeln!(document, "start_frame {}", self.start_frame);
        let _ = writeln!(document, "separator {}", encode_crawl_text(&self.separator));
        let _ = writeln!(document, "gap {}", self.gap_px);
        let _ = writeln!(
            document,
            "font {} {}",
            encode_crawl_text(&self.font_family),
            self.font_size_px
        );
        let _ = writeln!(document, "fill {}", self.fill);
        let _ = writeln!(document, "background {}", self.background);
        let _ = writeln!(document, "opacity {}", self.opacity);
        let _ = writeln!(
            document,
            "alignment {} {}",
            self.horizontal.token(),
            self.vertical.token()
        );
        document.push_str(&self.items_section);
        document.push('\n');
        Some(document)
    }
}

/// Parses a `Name=value` per-line title data row.
fn parse_title_row_draft(draft: &str) -> Result<Vec<fm_protocol::TitleRowValue>, ()> {
    let mut values = Vec::new();
    for line in draft.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((field, value)) = line.split_once('=') else {
            return Err(());
        };
        let field = field.trim();
        if field.is_empty() {
            return Err(());
        }
        values.push(fm_protocol::TitleRowValue {
            field: field.to_owned(),
            value: value.trim().to_owned(),
        });
    }
    Ok(values)
}

/// Parses blank-line-separated title data rows, one `Name=value` per line.
fn parse_title_row_cursor_draft(draft: &str) -> Result<Vec<Vec<fm_protocol::TitleRowValue>>, ()> {
    let mut rows = Vec::new();
    let mut current = Vec::new();
    for line in draft.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !current.is_empty() {
                rows.push(core::mem::take(&mut current));
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let Some((field, value)) = line.split_once('=') else {
            return Err(());
        };
        let field = field.trim();
        if field.is_empty() {
            return Err(());
        }
        current.push(fm_protocol::TitleRowValue {
            field: field.to_owned(),
            value: value.trim().to_owned(),
        });
    }
    if !current.is_empty() {
        rows.push(current);
    }
    if rows.is_empty() {
        return Err(());
    }
    Ok(rows)
}

/// A local preview of a data row against the title's replicated fields.
fn preview_bound_text(value: &fm_protocol::TitlePreviewBoundValue) -> String {
    match value {
        fm_protocol::TitlePreviewBoundValue::Text(text) => format!("\"{text}\""),
        fm_protocol::TitlePreviewBoundValue::Number(number) => number.to_string(),
        fm_protocol::TitlePreviewBoundValue::Color {
            red,
            green,
            blue,
            alpha,
        } => format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}"),
        fm_protocol::TitlePreviewBoundValue::Image(image) => format!("image:{image}"),
        fm_protocol::TitlePreviewBoundValue::Visible(visible) => format!("visible:{visible}"),
    }
}

fn row_preview_text(l: Locale, presentation: &TitleEditorPresentation, draft: &str) -> String {
    let Ok(values) = parse_title_row_draft(draft) else {
        return l.text(Msg::TitleRowEmpty).to_owned();
    };
    if values.is_empty() {
        return l.text(Msg::TitleRowEmpty).to_owned();
    }
    let mut lines = vec![l.text(Msg::TitleRowPreviewHeading).to_owned()];
    for value in values {
        match presentation
            .fields
            .iter()
            .find(|field| field.name == value.field)
        {
            Some(field) => lines.push(format!(
                "{}: {} -> {}",
                value.field, field.input, value.value
            )),
            None => lines.push(format!("{}: {}", value.field, l.text(Msg::TitleRowUnknown))),
        }
    }
    lines.join("\n")
}

/// The text field of `field` in `title`'s editor.
fn field_edit_id(title: InputId, field: WireTitleFieldId) -> egui::Id {
    egui::Id::new(("studio-title-field", title.get().get(), field.get().get()))
}

/// Projects the UI state's connection, view and session permissions into
/// the toolkit-free title workflow gate.
#[must_use]
pub(crate) fn title_gate(state: &StudioUiState) -> TitleGate {
    TitleGate::from_control(state.control_gate())
}

/// Projects the UI state's replicated project and title workflow answers
/// into the toolkit-free title workflow state.
#[must_use]
pub(crate) fn title_workflow_state(state: &StudioUiState) -> TitleState {
    let mut workflow = TitleState::new();
    for response in state.title_preview_states.values() {
        workflow.apply_preview_state_response(response.clone());
    }
    for response in state.title_row_cursors.values() {
        workflow.apply_cursor_response(response.clone());
    }
    for response in state.scoreboard_states.values() {
        workflow.apply_scoreboard_state_response(response.clone());
    }
    for response in state.crawl_states.values() {
        workflow.apply_crawl_state_response(response.clone());
    }
    if let Some(project) = &state.project_state {
        workflow.sync_project(project);
    }
    workflow
}

/// Resolves one title workflow intent against the session gates and the
/// observed title state, returning the accepted intent or refusal.
///
/// # Errors
///
/// Returns the session, permission, validation, stale-revision or missing
/// workflow state refusal that blocks `intent`.
pub(crate) fn resolve_title_intent(
    state: &StudioUiState,
    intent: TitleIntent,
) -> Result<TitleIntent, TitleRefusal> {
    let workflow = title_workflow_state(state);
    title_gate(state).resolve_with_state(state.view.as_ref(), &workflow, intent)
}

/// Converts one accepted toolkit-free title workflow intent into the shell's
/// operator intent.
#[must_use]
pub(crate) fn title_studio_intent(intent: TitleIntent) -> StudioIntent {
    match intent {
        TitleIntent::SetTitleRow {
            input,
            base_revision,
            require,
            values,
            keep_live,
        } => StudioIntent::SetTitleRow {
            input,
            base_revision,
            require,
            values,
            keep_live,
        },
        TitleIntent::RequestTitlePreviewState { input } => {
            StudioIntent::RequestTitlePreviewState { input }
        }
        TitleIntent::StageTitlePreview {
            input,
            values,
            policy,
        } => StudioIntent::StageTitlePreview {
            input,
            values,
            policy,
        },
        TitleIntent::CommitTitlePreview {
            input,
            base_revision,
            require,
        } => StudioIntent::CommitTitlePreview {
            input,
            base_revision,
            require,
        },
        TitleIntent::DiscardTitlePreview { input } => StudioIntent::DiscardTitlePreview { input },
        TitleIntent::TitleRowCursor { input, operation } => {
            StudioIntent::TitleRowCursor { input, operation }
        }
        TitleIntent::RequestScoreboardState { input } => {
            StudioIntent::RequestScoreboardState { input }
        }
        TitleIntent::InitScoreboard {
            input,
            preset,
            home_name,
            home_abbreviation,
            away_name,
            away_abbreviation,
        } => StudioIntent::InitScoreboard {
            input,
            preset,
            home_name,
            home_abbreviation,
            away_name,
            away_abbreviation,
        },
        TitleIntent::ScoreboardAction {
            input,
            expected_revision,
            entries,
        } => StudioIntent::ScoreboardAction {
            input,
            expected_revision,
            entries,
        },
        TitleIntent::RequestCrawlState { input } => StudioIntent::RequestCrawlState { input },
        TitleIntent::SetCrawlTexts { input, texts } => StudioIntent::SetCrawlTexts { input, texts },
        TitleIntent::SetCrawlDocument { input, document } => {
            StudioIntent::SetCrawlDocument { input, document }
        }
        TitleIntent::SetTitleFieldExposure {
            input,
            field,
            exposed,
        } => StudioIntent::SetTitleFieldExposure {
            input,
            field,
            exposed,
        },
        TitleIntent::TitlePreview(request) => StudioIntent::TitlePreview(request),
        TitleIntent::TitleAnimation(payload) => StudioIntent::TitleAnimation(payload),
    }
}

/// Resolves and converts one title workflow intent, returning the shell
/// intent only when the gates and observed state accept it.
fn title_studio_action(
    state: &StudioUiState,
    intent: TitleIntent,
) -> Result<StudioIntent, TitleRefusal> {
    resolve_title_intent(state, intent).map(title_studio_intent)
}

/// Resolves one title workflow intent and queues its shell intent when
/// accepted.
fn push_title_intent(
    state: &StudioUiState,
    intents: &mut Vec<StudioIntent>,
    intent: TitleIntent,
) -> Result<(), TitleRefusal> {
    let accepted = title_studio_action(state, intent)?;
    intents.push(accepted);
    Ok(())
}

/// The editor access for `state`. Commands need a ready connection with
/// synchronized state; the edit and air permissions survive a disconnect
/// (`previous`) so the operator can keep typing while Studio reconnects.
pub(crate) fn title_access(state: &StudioUiState, previous: TitleAccess) -> TitleAccess {
    let ready = title_gate(state).base_refusal().is_none() && state.project_state.is_some();
    if ready {
        TitleAccess::new(
            true,
            state.title_access.can_edit(),
            state.title_access.can_air(),
        )
    } else {
        TitleAccess::new(false, previous.can_edit(), previous.can_air())
    }
}

impl TitlesPanel {
    /// Applies worker answers in arrival order. Replies to requests the
    /// editor no longer waits for (already abandoned) are ignored.
    pub(crate) fn receive(&mut self, updates: impl IntoIterator<Item = TitleUpdate>) {
        for update in updates {
            match update {
                TitleUpdate::Reply(reply) => {
                    let _ = self.editor.apply_reply(reply);
                }
                TitleUpdate::Abandoned { request } => {
                    self.editor.abandon(request);
                }
            }
        }
    }

    /// Unblocks every title awaiting an answer from a worker that is gone.
    pub(crate) fn abandon_all(&mut self) {
        self.editor.abandon_all();
    }

    /// Updates access from the connection and observes the replicated
    /// titles. Without synchronized state the drafts are kept as they are.
    pub(crate) fn sync(&mut self, state: &StudioUiState) {
        self.editor
            .set_access(title_access(state, self.editor.access()));
        if let Some(project) = &state.project_state {
            // A refused snapshot keeps that title's last known values.
            let _ = self.editor.sync(project);
        }
        let list = self.editor.list();
        if !self
            .selected
            .is_some_and(|selected| list.iter().any(|entry| entry.title == selected))
        {
            self.selected = list.first().map(|entry| entry.title);
        }
        let previewed = self.selected.and_then(|title| {
            self.editor
                .presentation(title)
                .ok()
                .filter(|presentation| presentation.previewed)
                .map(|_| title)
        });
        if self
            .preview
            .as_ref()
            .is_some_and(|preview| Some(preview.title) != previewed)
        {
            self.preview = None;
        }
    }

    /// The selected title, if any.
    pub(crate) const fn selected(&self) -> Option<InputId> {
        self.selected
    }

    /// The title the operator asked to animate this frame, if any.
    pub(crate) const fn take_animate_request(&mut self) -> Option<InputId> {
        self.animate.take()
    }

    #[cfg(test)]
    pub(crate) const fn editor(&self) -> &TitleEditor {
        &self.editor
    }

    #[cfg(test)]
    pub(crate) const fn editor_mut(&mut self) -> &mut TitleEditor {
        &mut self.editor
    }

    pub(crate) fn draw(
        &mut self,
        ui: &mut Ui,
        state: &StudioUiState,
        intents: &mut Vec<StudioIntent>,
    ) {
        let l = l10n::locale(ui.ctx());
        ui.add(egui::Label::new(caption(l.text(Msg::TitlesIntro))).wrap());
        ui.add_space(2.0);
        let list = self.editor.list();
        if list.is_empty() {
            let (title, detail) = titles_empty_text(state);
            empty_state(ui, l.text(title), l.text(detail));
            return;
        }
        let view = state.view.as_ref();
        for entry in &list {
            let row = TitleRow::new(l, entry, view, Some(entry.title) == self.selected);
            let (response, animate) = ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let width = (ui.available_width() - ANIMATE_KEY_WIDTH - 4.0).max(120.0);
                    let response = draw_title_row(ui, &row, width);
                    let animate = animate_key(ui, l);
                    (response, animate)
                })
                .inner;
            ui.add_space(2.0);
            let mut chosen = animate.clicked();
            response.context_menu(|ui| {
                if ui
                    .button(l.text(Msg::TitleAnimate))
                    .on_hover_text(animate_hover(l))
                    .clicked()
                {
                    chosen = true;
                    ui.close();
                }
            });
            if response.clicked() {
                self.selected = Some(entry.title);
                self.focus_field = true;
            }
            if chosen {
                self.selected = Some(entry.title);
                self.animate = Some(entry.title);
            }
        }
        ui.add_space(4.0);
        let Some(title) = self.selected else {
            return;
        };
        let Ok(presentation) = self.editor.presentation(title) else {
            return;
        };
        self.draw_editor(ui, state, &presentation, intents);
        // A selected title opens with its first field ready for typing.
        if std::mem::take(&mut self.focus_field)
            && presentation.can_edit
            && let Some(first) = presentation.fields.first()
        {
            ui.memory_mut(|memory| memory.request_focus(field_edit_id(title, first.id)));
        }
    }

    #[allow(clippy::too_many_lines)] // one immediate-mode card
    fn draw_editor(
        &mut self,
        ui: &mut Ui,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        intents: &mut Vec<StudioIntent>,
    ) {
        let l = l10n::locale(ui.ctx());
        let title = presentation.title;
        let view = state.view.as_ref();
        let badge = title_air_badge(view, title, presentation.on_air);
        Frame::new()
            .fill(raised_color())
            .stroke(Stroke::new(
                crate::theme::line_width(),
                if badge == TitleAirBadge::OnAir {
                    PROGRAM.gamma_multiply(0.6)
                } else {
                    border_color()
                },
            ))
            .corner_radius(CornerRadius::same(5))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
                draw_editor_header(ui, l, presentation, badge, view);
                self.draw_timeline(ui, l, state, title);
                if presentation.stale || presentation.notice == Some(TitleNotice::Conflict) {
                    self.draw_conflict_banner(ui, l, presentation);
                } else if let Some(TitleNotice::Rejected(reason)) = presentation.notice {
                    banner(ui, ERROR, &rejected_text(l, reason));
                }
                ui.add_space(2.0);
                // Which fields the template shows browsers (GX-006).
                let exposure: Vec<(WireTitleFieldId, bool)> = state
                    .project_state
                    .as_ref()
                    .and_then(|project| {
                        project.titles().iter().find(|status| status.input == title)
                    })
                    .map(|status| {
                        status
                            .fields
                            .iter()
                            .map(|field| (field.field, field.exposed))
                            .collect()
                    })
                    .unwrap_or_default();
                for field in &presentation.fields {
                    let web = exposure
                        .iter()
                        .find(|(id, _)| *id == field.id)
                        .map(|(_, exposed)| *exposed);
                    self.draw_field(ui, l, state, presentation, field, web, intents);
                }
                if presentation.previewed
                    && let Some(preview) = self.preview.as_ref().filter(|p| p.title == title)
                {
                    draw_preview(ui, l, preview);
                }
                ui.add_space(4.0);
                ui.separator();
                self.draw_actions(ui, state, presentation, intents);
                if presentation.pending {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(12.0).color(AMBER));
                        ui.label(
                            RichText::new(l.text(Msg::TitlePending))
                                .size(crate::theme::legible(11.0))
                                .color(AMBER),
                        );
                    });
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(100));
                }
                // Keep the primary actions beside the edited fields, above the data tools.
                self.draw_row_section(ui, l, state, presentation, intents);
                self.draw_scoreboard_section(ui, l, state, presentation, intents);
                self.draw_crawl_section(ui, l, state, presentation, intents);
                self.draw_cursor_section(ui, l, state, presentation, intents);
            });
    }

    /// The title data-row authoring section (GX-005): a `Name=value` draft,
    /// a local preview against the replicated field names, and one atomic
    /// daemon-side row application.
    fn draw_row_section(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        intents: &mut Vec<StudioIntent>,
    ) {
        ui.add_space(4.0);
        ui.separator();
        ui.label(RichText::new(l.text(Msg::TitleRowSection)).strong());
        ui.add(
            egui::TextEdit::multiline(&mut self.row_draft)
                .desired_rows(3)
                .hint_text(l.text(Msg::TitleRowHint)),
        )
        .on_hover_text(l.text(Msg::TitleRowHint));
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    presentation.can_edit,
                    egui::Button::new(l.text(Msg::TitleRowPreview)),
                )
                .hint(
                    l.text(Msg::TitleRowPreviewHover),
                    Msg::ReasonNoEditProject.en(),
                )
                .clicked()
            {
                self.row_preview = Some(row_preview_text(l, presentation, &self.row_draft));
            }
            ui.checkbox(&mut self.row_keep_live, l.text(Msg::TitleRowKeepLive))
                .on_hover_text(l.text(Msg::TitleRowKeepLiveHover));
            if ui
                .add_enabled(
                    presentation.can_edit,
                    egui::Button::new(l.text(Msg::TitleRowApply)),
                )
                .hint(
                    l.text(Msg::TitleRowApplyHover),
                    Msg::ReasonNoEditProject.en(),
                )
                .clicked()
            {
                match parse_title_row_draft(&self.row_draft) {
                    Ok(values) if !values.is_empty() => {
                        let intent = TitleIntent::SetTitleRow {
                            input: presentation.title,
                            base_revision: presentation.live_revision,
                            require: if presentation.on_air {
                                fm_protocol::TitleAirRequirement::OnAir
                            } else {
                                fm_protocol::TitleAirRequirement::OffAir
                            },
                            values,
                            keep_live: self.row_keep_live,
                        };
                        if let Err(refusal) = push_title_intent(state, intents, intent) {
                            self.row_preview = Some(refusal.text(l).to_owned());
                        }
                    }
                    Ok(_) | Err(()) => {
                        self.row_preview = Some(l.text(Msg::TitleRowEmpty).to_owned());
                    }
                }
            }
        });
        if let Some(preview) = &self.row_preview {
            ui.label(RichText::new(preview).small().color(muted_color()));
        }
        self.draw_preview_state_section(ui, l, state, presentation, intents);
    }

    /// GX-005, Protocol 2.183: load a bounded row list into the title's
    /// daemon-side cursor, navigate or select by exact key, and stage or
    /// apply the selected row through the title's template.
    #[allow(clippy::too_many_lines)] // one cursor editor
    fn draw_cursor_section(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        intents: &mut Vec<StudioIntent>,
    ) {
        let title = presentation.title;
        ui.add_space(4.0);
        ui.separator();
        ui.label(RichText::new(l.text(Msg::TitleCursorSection)).strong());
        ui.add(
            egui::TextEdit::multiline(&mut self.cursor_draft)
                .desired_rows(3)
                .hint_text(l.text(Msg::TitleCursorHint)),
        )
        .on_hover_text(l.text(Msg::TitleCursorHint));
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    presentation.can_edit,
                    egui::Button::new(l.text(Msg::TitleCursorLoad)),
                )
                .hint(
                    l.text(Msg::TitleCursorLoadHover),
                    Msg::ReasonNoEditProject.en(),
                )
                .clicked()
            {
                match parse_title_row_cursor_draft(&self.cursor_draft) {
                    Ok(rows) => {
                        let intent = TitleIntent::TitleRowCursor {
                            input: title,
                            operation: fm_protocol::TitleRowCursorOperation::Load {
                                rows,
                                edge: if self.cursor_edge_wrap {
                                    fm_protocol::TitleRowCursorEdge::Wrap
                                } else {
                                    fm_protocol::TitleRowCursorEdge::Stop
                                },
                            },
                        };
                        if let Err(refusal) = push_title_intent(state, intents, intent) {
                            self.row_preview = Some(refusal.text(l).to_owned());
                        }
                    }
                    Err(()) => {
                        self.row_preview = Some(l.text(Msg::TitleCursorEmpty).to_owned());
                    }
                }
            }
            ui.checkbox(&mut self.cursor_edge_wrap, l.text(Msg::TitleCursorWrap))
                .on_hover_text(l.text(Msg::TitleCursorWrapHover));
            if ui
                .button(l.text(Msg::TitleCursorRefresh))
                .on_hover_text(l.text(Msg::TitleCursorRefreshHover))
                .clicked()
            {
                let _ = push_title_intent(
                    state,
                    intents,
                    TitleIntent::TitleRowCursor {
                        input: title,
                        operation: fm_protocol::TitleRowCursorOperation::Status,
                    },
                );
            }
            if ui
                .add_enabled(
                    presentation.can_edit,
                    egui::Button::new(l.text(Msg::TitleCursorClear)),
                )
                .hint(
                    l.text(Msg::TitleCursorClearHover),
                    Msg::ReasonNoEditProject.en(),
                )
                .clicked()
            {
                let _ = push_title_intent(
                    state,
                    intents,
                    TitleIntent::TitleRowCursor {
                        input: title,
                        operation: fm_protocol::TitleRowCursorOperation::Clear,
                    },
                );
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(l.text(Msg::TitleCursorKey)).small());
            ui.add(
                egui::TextEdit::singleline(&mut self.cursor_select_key)
                    .desired_width(110.0)
                    .hint_text(l.text(Msg::TitleCursorKeyHint)),
            )
            .on_hover_text(l.text(Msg::TitleCursorKeyHint));
            ui.label(RichText::new(l.text(Msg::TitleCursorValue)).small());
            ui.add(egui::TextEdit::singleline(&mut self.cursor_select_value).desired_width(140.0))
                .on_hover_text(l.text(Msg::TitleCursorValueHint));
            if ui
                .add_enabled(
                    presentation.can_edit && !self.cursor_select_key.trim().is_empty(),
                    egui::Button::new(l.text(Msg::TitleCursorSelect)),
                )
                .hint(
                    l.text(Msg::TitleCursorSelectHover),
                    Msg::ReasonNoEditProject.en(),
                )
                .clicked()
            {
                let _ = push_title_intent(
                    state,
                    intents,
                    TitleIntent::TitleRowCursor {
                        input: title,
                        operation: fm_protocol::TitleRowCursorOperation::SelectWhere {
                            key: self.cursor_select_key.trim().to_owned(),
                            value: self.cursor_select_value.clone(),
                        },
                    },
                );
            }
        });
        ui.horizontal(|ui| {
            let buttons = [
                (
                    Msg::TitleCursorFirst,
                    Msg::TitleCursorFirstHover,
                    fm_protocol::TitleRowCursorNavigation::First,
                ),
                (
                    Msg::TitleCursorPrevious,
                    Msg::TitleCursorPreviousHover,
                    fm_protocol::TitleRowCursorNavigation::Previous,
                ),
                (
                    Msg::TitleCursorNext,
                    Msg::TitleCursorNextHover,
                    fm_protocol::TitleRowCursorNavigation::Next,
                ),
                (
                    Msg::TitleCursorLast,
                    Msg::TitleCursorLastHover,
                    fm_protocol::TitleRowCursorNavigation::Last,
                ),
            ];
            for (label, hover, navigation) in buttons {
                if ui
                    .add_enabled(presentation.can_edit, egui::Button::new(l.text(label)))
                    .hint(l.text(hover), Msg::ReasonNoEditProject.en())
                    .clicked()
                {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::TitleRowCursor {
                            input: title,
                            operation: fm_protocol::TitleRowCursorOperation::Navigate {
                                navigation,
                            },
                        },
                    );
                }
            }
        });
        if let Some((_, message)) = state
            .title_row_cursor_error
            .as_ref()
            .filter(|(failed, _)| *failed == title)
        {
            ui.label(
                RichText::new(l.format(Msg::TitleCursorError, &[("error", Arg::Str(message))]))
                    .small()
                    .color(AMBER),
            );
        }
        let Some(cursor) = state.title_row_cursors.get(&title) else {
            return;
        };
        if let Some(error) = &cursor.error {
            ui.label(
                RichText::new(l.format(Msg::TitleCursorError, &[("error", Arg::Str(error))]))
                    .small()
                    .color(AMBER),
            );
        }
        let edge = match cursor.edge {
            fm_protocol::TitleRowCursorEdge::Stop => l.text(Msg::TitleCursorEdgeStop),
            fm_protocol::TitleRowCursorEdge::Wrap => l.text(Msg::TitleCursorEdgeWrap),
        };
        let status = if !cursor.loaded {
            l.text(Msg::TitleCursorNoRows).to_owned()
        } else if let Some(selected) = cursor.selected {
            let row = cursor
                .row
                .iter()
                .map(|value| format!("{}={}", value.field, value.value))
                .collect::<Vec<_>>()
                .join(", ");
            l.format(
                Msg::TitleCursorState,
                &[
                    ("index", Arg::Plain(u64::from(selected) + 1)),
                    ("rows", Arg::Plain(u64::from(cursor.rows))),
                    ("edge", Arg::Str(edge)),
                    ("row", Arg::Str(&row)),
                ],
            )
        } else {
            l.format(
                Msg::TitleCursorNoSelection,
                &[
                    ("rows", Arg::Plain(u64::from(cursor.rows))),
                    ("edge", Arg::Str(edge)),
                ],
            )
        };
        ui.label(RichText::new(status).small().color(muted_color()));
        if cursor.selected.is_some() {
            ui.horizontal(|ui| {
                let policy = if self.row_keep_live {
                    fm_protocol::TitlePreviewPolicy::KeepLiveOnError
                } else {
                    fm_protocol::TitlePreviewPolicy::RequireComplete
                };
                if ui
                    .add_enabled(
                        presentation.can_edit,
                        egui::Button::new(l.text(Msg::TitleCursorStage)),
                    )
                    .hint(
                        l.text(Msg::TitleCursorStageHover),
                        Msg::ReasonNoEditProject.en(),
                    )
                    .clicked()
                {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::TitleRowCursor {
                            input: title,
                            operation: fm_protocol::TitleRowCursorOperation::Stage { policy },
                        },
                    );
                }
                if ui
                    .add_enabled(
                        presentation.can_edit,
                        egui::Button::new(l.text(Msg::TitleCursorBind)),
                    )
                    .hint(
                        l.text(Msg::TitleCursorBindHover),
                        Msg::ReasonNoEditProject.en(),
                    )
                    .clicked()
                {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::TitleRowCursor {
                            input: title,
                            operation: fm_protocol::TitleRowCursorOperation::Bind {
                                base_revision: presentation.live_revision,
                                require: if presentation.on_air {
                                    fm_protocol::TitleAirRequirement::OnAir
                                } else {
                                    fm_protocol::TitleAirRequirement::OffAir
                                },
                                keep_live: self.row_keep_live,
                            },
                        },
                    );
                }
            });
        }
    }

    /// Editable scoreboard team names, abbreviations, featured players, and
    /// clock values (GX-003).
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)] // team and clock editors
    fn draw_scoreboard_details(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        board: &fm_protocol::ScoreboardState,
        response: &fm_protocol::ScoreboardStateResponse,
        intents: &mut Vec<StudioIntent>,
    ) {
        let title = presentation.title;
        let loaded = (title, response.request_id.clone(), board.revision);
        if self.scoreboard_loaded.as_ref() != Some(&loaded) {
            self.home_name.clone_from(&board.home.name);
            self.home_abbreviation.clone_from(&board.home.abbreviation);
            self.home_player
                .clone_from(&board.home.player.clone().unwrap_or_default());
            self.away_name.clone_from(&board.away.name);
            self.away_abbreviation.clone_from(&board.away.abbreviation);
            self.away_player
                .clone_from(&board.away.player.clone().unwrap_or_default());
            self.clock_ms_draft = board.clock.value_ms.to_string();
            self.shot_clock_ms_draft = board
                .shot_clock
                .as_ref()
                .map_or_else(String::new, |clock| clock.value_ms.to_string());
            self.shot_clock_duration_draft = self.shot_clock_ms_draft.clone();
            self.home_roster_add.clear();
            self.away_roster_add.clear();
            self.home_roster_number.clear();
            self.away_roster_number.clear();
            self.clock_format = board.clock.format;
            self.shot_clock_format = board.shot_clock.as_ref().map_or(
                fm_protocol::ScoreboardClockFormat::MinutesSeconds,
                |clock| clock.format,
            );
            self.scoreboard_loaded = Some(loaded);
        }
        for (side, label, name, abbreviation, player) in [
            (
                "home",
                l.text(Msg::ScoreboardHomeTeam),
                &mut self.home_name,
                &mut self.home_abbreviation,
                &mut self.home_player,
            ),
            (
                "away",
                l.text(Msg::ScoreboardAwayTeam),
                &mut self.away_name,
                &mut self.away_abbreviation,
                &mut self.away_player,
            ),
        ] {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(label).small().color(muted_color()));
                ui.add(
                    egui::TextEdit::singleline(name)
                        .desired_width(100.0)
                        .hint_text(l.text(Msg::ScoreboardTeamName)),
                );
                ui.add(
                    egui::TextEdit::singleline(abbreviation)
                        .desired_width(52.0)
                        .hint_text(l.text(Msg::ScoreboardTeamAbbr)),
                );
                ui.add(
                    egui::TextEdit::singleline(player)
                        .desired_width(100.0)
                        .hint_text(l.text(Msg::ScoreboardFeaturedPlayer)),
                );
                if ui
                    .add_enabled(
                        presentation.can_edit,
                        egui::Button::new(l.text(Msg::ScoreboardApplyTeam)),
                    )
                    .clicked()
                {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::ScoreboardAction {
                            input: title,
                            expected_revision: board.revision,
                            entries: vec![
                                fm_protocol::ScoreboardEntry {
                                    key: format!("{side}.name"),
                                    value: name.clone(),
                                },
                                fm_protocol::ScoreboardEntry {
                                    key: format!("{side}.abbreviation"),
                                    value: abbreviation.clone(),
                                },
                                fm_protocol::ScoreboardEntry {
                                    key: format!("{side}.player"),
                                    value: player.clone(),
                                },
                            ],
                        },
                    );
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.clock_ms_draft)
                    .desired_width(80.0)
                    .hint_text(l.text(Msg::ScoreboardGameClockMs)),
            );
            if board.shot_clock.is_some() {
                ui.add(
                    egui::TextEdit::singleline(&mut self.shot_clock_ms_draft)
                        .desired_width(80.0)
                        .hint_text(l.text(Msg::ScoreboardShotClockMs)),
                );
            }
            if ui
                .add_enabled(
                    presentation.can_edit,
                    egui::Button::new(l.text(Msg::ScoreboardSetClocks)),
                )
                .clicked()
            {
                let mut entries = Vec::new();
                if let Ok(value) = self.clock_ms_draft.trim().parse::<u64>() {
                    entries.push(fm_protocol::ScoreboardEntry {
                        key: "clock.ms".into(),
                        value: value.to_string(),
                    });
                }
                if board.shot_clock.is_some()
                    && let Ok(value) = self.shot_clock_ms_draft.trim().parse::<u64>()
                {
                    entries.push(fm_protocol::ScoreboardEntry {
                        key: "shot_clock.ms".into(),
                        value: value.to_string(),
                    });
                }
                if !entries.is_empty() {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::ScoreboardAction {
                            input: title,
                            expected_revision: board.revision,
                            entries,
                        },
                    );
                }
            }
            if board.shot_clock.is_some() {
                ui.add(
                    egui::TextEdit::singleline(&mut self.shot_clock_duration_draft)
                        .desired_width(80.0)
                        .hint_text(l.text(Msg::ScoreboardShotDurationHint)),
                );
                if ui
                    .add_enabled(
                        presentation.can_edit,
                        egui::Button::new(l.text(Msg::ScoreboardShotDuration)),
                    )
                    .clicked()
                    && let Ok(value) = self.shot_clock_duration_draft.trim().parse::<u64>()
                {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::ScoreboardAction {
                            input: title,
                            expected_revision: board.revision,
                            entries: vec![fm_protocol::ScoreboardEntry {
                                key: "shot_clock.duration".into(),
                                value: value.to_string(),
                            }],
                        },
                    );
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(l.text(Msg::ScoreboardClockFormat))
                    .small()
                    .color(muted_color()),
            );
            egui::ComboBox::from_id_salt(("scoreboard-clock-format", title))
                .selected_text(self.clock_format.token())
                .show_ui(ui, |ui| {
                    for format in fm_protocol::ScoreboardClockFormat::ALL {
                        ui.selectable_value(&mut self.clock_format, format, format.token());
                    }
                });
            if board.shot_clock.is_some() {
                ui.label(
                    RichText::new(l.text(Msg::ScoreboardShotFormat))
                        .small()
                        .color(muted_color()),
                );
                egui::ComboBox::from_id_salt(("scoreboard-shot-format", title))
                    .selected_text(self.shot_clock_format.token())
                    .show_ui(ui, |ui| {
                        for format in fm_protocol::ScoreboardClockFormat::ALL {
                            ui.selectable_value(
                                &mut self.shot_clock_format,
                                format,
                                format.token(),
                            );
                        }
                    });
            }
            if ui
                .add_enabled(
                    presentation.can_edit,
                    egui::Button::new(l.text(Msg::ScoreboardSetFormats)),
                )
                .clicked()
            {
                let mut entries = vec![fm_protocol::ScoreboardEntry {
                    key: "clock.format".into(),
                    value: self.clock_format.token().into(),
                }];
                if board.shot_clock.is_some() {
                    entries.push(fm_protocol::ScoreboardEntry {
                        key: "shot_clock.format".into(),
                        value: self.shot_clock_format.token().into(),
                    });
                }
                let _ = push_title_intent(
                    state,
                    intents,
                    TitleIntent::ScoreboardAction {
                        input: title,
                        expected_revision: board.revision,
                        entries,
                    },
                );
            }
        });
        for (side, roster, add_draft, number_draft) in [
            (
                "home",
                &board.home.roster,
                &mut self.home_roster_add,
                &mut self.home_roster_number,
            ),
            (
                "away",
                &board.away.roster,
                &mut self.away_roster_add,
                &mut self.away_roster_number,
            ),
        ] {
            if !roster.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for (index, player) in roster.iter().enumerate() {
                        ui.label(RichText::new(player).small().color(muted_color()));
                        if ui
                            .add_enabled(
                                presentation.can_edit,
                                egui::Button::new(l.text(Msg::ScoreboardRosterFeature)),
                            )
                            .clicked()
                        {
                            let _ = push_title_intent(
                                state,
                                intents,
                                TitleIntent::ScoreboardAction {
                                    input: title,
                                    expected_revision: board.revision,
                                    entries: vec![fm_protocol::ScoreboardEntry {
                                        key: format!("{side}.roster.select"),
                                        value: index.to_string(),
                                    }],
                                },
                            );
                        }
                        if ui
                            .add_enabled(
                                presentation.can_edit,
                                egui::Button::new(l.text(Msg::ScoreboardRosterRemove)),
                            )
                            .clicked()
                        {
                            let _ = push_title_intent(
                                state,
                                intents,
                                TitleIntent::ScoreboardAction {
                                    input: title,
                                    expected_revision: board.revision,
                                    entries: vec![fm_protocol::ScoreboardEntry {
                                        key: format!("{side}.roster.remove"),
                                        value: index.to_string(),
                                    }],
                                },
                            );
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(add_draft)
                        .desired_width(120.0)
                        .hint_text(l.text(Msg::ScoreboardRosterAddHint)),
                );
                if ui
                    .add_enabled(
                        presentation.can_edit,
                        egui::Button::new(l.text(Msg::ScoreboardRosterAdd)),
                    )
                    .clicked()
                    && !add_draft.trim().is_empty()
                {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::ScoreboardAction {
                            input: title,
                            expected_revision: board.revision,
                            entries: vec![fm_protocol::ScoreboardEntry {
                                key: format!("{side}.roster.add"),
                                value: add_draft.trim().to_owned(),
                            }],
                        },
                    );
                }
            });
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(number_draft)
                        .desired_width(60.0)
                        .hint_text(l.text(Msg::ScoreboardJerseyNumber)),
                );
                if ui
                    .add_enabled(
                        presentation.can_edit,
                        egui::Button::new(l.text(Msg::ScoreboardSelectByNumber)),
                    )
                    .clicked()
                    && let Ok(number) = number_draft.trim().parse::<u16>()
                {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::ScoreboardAction {
                            input: title,
                            expected_revision: board.revision,
                            entries: vec![fm_protocol::ScoreboardEntry {
                                key: format!("{side}.roster.number"),
                                value: number.to_string(),
                            }],
                        },
                    );
                }
            });
        }
    }

    /// GX-003 crawl controls (Protocol 2.181): reads the selected title's
    /// crawl and edits its ordered item texts.
    #[allow(clippy::too_many_lines)]
    fn draw_crawl_section(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        intents: &mut Vec<StudioIntent>,
    ) {
        let title = presentation.title;
        ui.add_space(4.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new(l.text(Msg::CrawlSection)).strong());
            if ui
                .button(l.text(Msg::CrawlRefresh))
                .on_hover_text(l.text(Msg::CrawlRefreshHover))
                .clicked()
            {
                let _ = push_title_intent(
                    state,
                    intents,
                    TitleIntent::RequestCrawlState { input: title },
                );
            }
        });
        if let Some((_, message)) = state
            .crawl_state_error
            .as_ref()
            .filter(|(failed, _)| *failed == title)
        {
            ui.label(
                RichText::new(l.format(Msg::CrawlError, &[("error", Arg::Str(message))]))
                    .small()
                    .color(AMBER),
            );
        }
        let Some(response) = state.crawl_states.get(&title) else {
            return;
        };
        if response.document.is_none() {
            ui.label(
                RichText::new(l.text(Msg::CrawlNone))
                    .small()
                    .color(muted_color()),
            );
            return;
        }
        if self
            .crawl_loaded
            .as_ref()
            .is_none_or(|(input, request)| *input != title || request != &response.request_id)
        {
            self.crawl_draft = response.texts.join("\n");
            self.crawl_document_draft = response.document.clone().unwrap_or_default();
            self.crawl_config = CrawlConfigDraft::parse(&self.crawl_document_draft);
            self.crawl_loaded = Some((title, response.request_id.clone()));
        }
        ui.add(
            egui::TextEdit::multiline(&mut self.crawl_draft)
                .desired_rows(3)
                .hint_text(l.text(Msg::CrawlHint)),
        );
        if ui
            .add_enabled(
                presentation.can_edit,
                egui::Button::new(l.text(Msg::CrawlApply)),
            )
            .clicked()
        {
            let texts = self
                .crawl_draft
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if !texts.is_empty() {
                let _ = push_title_intent(
                    state,
                    intents,
                    TitleIntent::SetCrawlTexts {
                        input: title,
                        texts,
                    },
                );
            }
        }
        self.draw_crawl_config(ui, l, state, presentation, intents);
        ui.add(
            egui::TextEdit::multiline(&mut self.crawl_document_draft)
                .desired_rows(4)
                .hint_text(l.text(Msg::CrawlDocumentHint)),
        );
        if ui
            .add_enabled(
                presentation.can_edit,
                egui::Button::new(l.text(Msg::CrawlDocumentApply)),
            )
            .clicked()
            && !self.crawl_document_draft.trim().is_empty()
        {
            let _ = push_title_intent(
                state,
                intents,
                TitleIntent::SetCrawlDocument {
                    input: title,
                    document: self.crawl_document_draft.clone(),
                },
            );
        }
    }

    /// Structured crawl configuration (GX-003): edits the canonical
    /// configuration fields while preserving the document's item section.
    #[allow(clippy::too_many_lines)] // one field per crawl configuration line
    fn draw_crawl_config(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        intents: &mut Vec<StudioIntent>,
    ) {
        let title = presentation.title;
        let Some(config) = self.crawl_config.as_mut() else {
            return;
        };
        ui.label(RichText::new(l.text(Msg::CrawlConfigSection)).strong());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(l.text(Msg::CrawlMode))
                    .small()
                    .color(muted_color()),
            );
            egui::ComboBox::from_id_salt(("crawl-mode", title))
                .selected_text(config.mode.token())
                .show_ui(ui, |ui| {
                    for mode in CrawlModeDraft::ALL {
                        ui.selectable_value(&mut config.mode, mode, mode.token());
                    }
                });
            ui.label(
                RichText::new(l.text(Msg::CrawlSpeed))
                    .small()
                    .color(muted_color()),
            );
            ui.add(
                egui::DragValue::new(&mut config.speed_pixels)
                    .range(1..=u32::MAX)
                    .prefix("px "),
            );
            ui.add(
                egui::DragValue::new(&mut config.speed_seconds)
                    .range(1..=u32::MAX)
                    .prefix("/ "),
            );
            ui.label(
                RichText::new(l.text(Msg::CrawlStartFrame))
                    .small()
                    .color(muted_color()),
            );
            ui.add(egui::DragValue::new(&mut config.start_frame));
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(l.text(Msg::CrawlBounds))
                    .small()
                    .color(muted_color()),
            );
            ui.label(RichText::new(l.text(Msg::CrawlBoundsX)).small());
            ui.add(egui::DragValue::new(&mut config.bounds_x));
            ui.label(RichText::new(l.text(Msg::CrawlBoundsY)).small());
            ui.add(egui::DragValue::new(&mut config.bounds_y));
            ui.label(RichText::new(l.text(Msg::CrawlBoundsWidth)).small());
            ui.add(egui::DragValue::new(&mut config.bounds_width).range(1..=u32::MAX));
            ui.label(RichText::new(l.text(Msg::CrawlBoundsHeight)).small());
            ui.add(egui::DragValue::new(&mut config.bounds_height).range(1..=u32::MAX));
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(l.text(Msg::CrawlFrameRate))
                    .small()
                    .color(muted_color()),
            );
            ui.label(RichText::new(l.text(Msg::CrawlFrameRateNumerator)).small());
            ui.add(egui::DragValue::new(&mut config.frame_rate_numerator).range(1..=u32::MAX));
            ui.label(RichText::new(l.text(Msg::CrawlFrameRateDenominator)).small());
            ui.add(egui::DragValue::new(&mut config.frame_rate_denominator).range(1..=u32::MAX));
            ui.label(
                RichText::new(l.text(Msg::CrawlGap))
                    .small()
                    .color(muted_color()),
            );
            ui.add(egui::DragValue::new(&mut config.gap_px));
            ui.label(
                RichText::new(l.text(Msg::CrawlOpacity))
                    .small()
                    .color(muted_color()),
            );
            ui.add(egui::DragValue::new(&mut config.opacity).range(0..=255));
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(l.text(Msg::CrawlSeparator))
                    .small()
                    .color(muted_color()),
            );
            ui.add(
                egui::TextEdit::singleline(&mut config.separator)
                    .desired_width(80.0)
                    .hint_text(" | "),
            );
            ui.label(
                RichText::new(l.text(Msg::CrawlFontFamily))
                    .small()
                    .color(muted_color()),
            );
            ui.add(
                egui::TextEdit::singleline(&mut config.font_family)
                    .desired_width(90.0)
                    .hint_text(l.text(Msg::CrawlFontFamily)),
            );
            ui.label(RichText::new(l.text(Msg::CrawlFontSize)).small());
            ui.add(egui::DragValue::new(&mut config.font_size_px).range(1..=512));
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(l.text(Msg::CrawlFill))
                    .small()
                    .color(muted_color()),
            );
            ui.add(
                egui::TextEdit::singleline(&mut config.fill)
                    .desired_width(90.0)
                    .hint_text("#ffffffff"),
            );
            ui.label(
                RichText::new(l.text(Msg::CrawlBackground))
                    .small()
                    .color(muted_color()),
            );
            ui.add(
                egui::TextEdit::singleline(&mut config.background)
                    .desired_width(90.0)
                    .hint_text("none"),
            );
            ui.label(
                RichText::new(l.text(Msg::CrawlAlignmentHorizontal))
                    .small()
                    .color(muted_color()),
            );
            egui::ComboBox::from_id_salt(("crawl-align-h", title))
                .selected_text(config.horizontal.token())
                .show_ui(ui, |ui| {
                    for value in CrawlAlignmentDraft::ALL {
                        ui.selectable_value(&mut config.horizontal, value, value.token());
                    }
                });
            ui.label(
                RichText::new(l.text(Msg::CrawlAlignmentVertical))
                    .small()
                    .color(muted_color()),
            );
            egui::ComboBox::from_id_salt(("crawl-align-v", title))
                .selected_text(config.vertical.token())
                .show_ui(ui, |ui| {
                    for value in CrawlAlignmentDraft::ALL {
                        ui.selectable_value(&mut config.vertical, value, value.token());
                    }
                });
        });
        let document = ui
            .add_enabled(
                presentation.can_edit,
                egui::Button::new(l.text(Msg::CrawlConfigApply)),
            )
            .clicked()
            .then(|| config.to_document())
            .flatten();
        if let Some(document) = document
            && let Ok(intent) = title_studio_action(
                state,
                TitleIntent::SetCrawlDocument {
                    input: title,
                    document: document.clone(),
                },
            )
        {
            self.crawl_document_draft.clone_from(&document);
            intents.push(intent);
        }
    }

    /// GX-003 scoreboard controls (Protocol 2.176): shows the daemon board
    /// state for the selected title and sends one action batch per click.
    #[allow(clippy::too_many_lines)] // one scoreboard control block
    fn draw_scoreboard_section(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        intents: &mut Vec<StudioIntent>,
    ) {
        let title = presentation.title;
        ui.add_space(4.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new(l.text(Msg::ScoreboardSection)).strong());
            if ui
                .button(l.text(Msg::ScoreboardRefresh))
                .on_hover_text(l.text(Msg::ScoreboardRefreshHover))
                .clicked()
            {
                let _ = push_title_intent(
                    state,
                    intents,
                    TitleIntent::RequestScoreboardState { input: title },
                );
            }
        });
        if let Some((_, message)) = state
            .scoreboard_state_error
            .as_ref()
            .filter(|(failed, _)| *failed == title)
        {
            ui.label(
                RichText::new(l.format(Msg::ScoreboardError, &[("error", Arg::Str(message))]))
                    .small()
                    .color(AMBER),
            );
        }
        let Some(response) = state.scoreboard_states.get(&title) else {
            return;
        };
        let Some(board) = &response.state else {
            ui.label(
                RichText::new(l.text(Msg::ScoreboardNone))
                    .small()
                    .color(muted_color()),
            );
            let presets = [
                fm_protocol::ScoreboardPreset::Basketball,
                fm_protocol::ScoreboardPreset::AmericanFootball,
                fm_protocol::ScoreboardPreset::IceHockey,
                fm_protocol::ScoreboardPreset::Soccer,
            ];
            ui.horizontal_wrapped(|ui| {
                for preset in presets {
                    let label = match preset {
                        fm_protocol::ScoreboardPreset::Basketball => "Basketball",
                        fm_protocol::ScoreboardPreset::AmericanFootball => "Football",
                        fm_protocol::ScoreboardPreset::IceHockey => "Hockey",
                        fm_protocol::ScoreboardPreset::Soccer => "Soccer",
                    };
                    if ui
                        .add_enabled(
                            presentation.can_edit,
                            egui::Button::new(format!("{} {label}", l.text(Msg::ScoreboardStart))),
                        )
                        .clicked()
                    {
                        let _ = push_title_intent(
                            state,
                            intents,
                            TitleIntent::InitScoreboard {
                                input: title,
                                preset,
                                home_name: "Home".into(),
                                home_abbreviation: "HOME".into(),
                                away_name: "Away".into(),
                                away_abbreviation: "AWAY".into(),
                            },
                        );
                    }
                }
            });
            return;
        };
        ui.label(
            RichText::new(l.format(
                Msg::ScoreboardScore,
                &[
                    ("home", Arg::Str(&board.home.name)),
                    ("home_score", Arg::Plain(u64::from(board.home.score))),
                    ("away", Arg::Str(&board.away.name)),
                    ("away_score", Arg::Plain(u64::from(board.away.score))),
                    ("period", Arg::Plain(u64::from(board.period))),
                ],
            ))
            .small()
            .color(text_color()),
        );
        let clock_state = if board.clock.running {
            l.text(Msg::ScoreboardRunning)
        } else {
            l.text(Msg::ScoreboardStopped)
        };
        ui.label(
            RichText::new(l.format(
                Msg::ScoreboardClock,
                &[
                    ("clock", Arg::Str(&board.clock.display)),
                    ("running", Arg::Str(clock_state)),
                ],
            ))
            .small()
            .color(muted_color()),
        );
        if let Some(shot) = &board.shot_clock {
            let shot_state = if shot.running {
                l.text(Msg::ScoreboardRunning)
            } else {
                l.text(Msg::ScoreboardStopped)
            };
            ui.label(
                RichText::new(l.format(
                    Msg::ScoreboardShotClock,
                    &[
                        ("clock", Arg::Str(&shot.display)),
                        ("running", Arg::Str(shot_state)),
                    ],
                ))
                .small()
                .color(muted_color()),
            );
        }
        self.draw_scoreboard_details(ui, l, state, presentation, board, response, intents);
        let mut entries: Option<Vec<fm_protocol::ScoreboardEntry>> = None;
        let entry = |key: &str, value: &str| fm_protocol::ScoreboardEntry {
            key: key.to_owned(),
            value: value.to_owned(),
        };
        ui.horizontal_wrapped(|ui| {
            for (side, score) in [("home", board.home.score), ("away", board.away.score)] {
                if ui
                    .add_enabled(presentation.can_edit, egui::Button::new("−"))
                    .clicked()
                {
                    entries = Some(vec![entry(side, &score.saturating_sub(1).to_string())]);
                }
                ui.label(mono(format!("{side} {score}")));
                if ui
                    .add_enabled(presentation.can_edit, egui::Button::new("+"))
                    .clicked()
                {
                    entries = Some(vec![entry(side, &score.saturating_add(1).to_string())]);
                }
            }
        });
        // Score buttons use the `<side>.score` key; period and clocks follow.
        if let Some(mut batch) = entries.take() {
            for item in &mut batch {
                if item.key == "home" {
                    item.key = "home.score".into();
                } else if item.key == "away" {
                    item.key = "away.score".into();
                }
            }
            entries = Some(batch);
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(presentation.can_edit, egui::Button::new("−"))
                .clicked()
            {
                entries = Some(vec![entry(
                    "period",
                    &board.period.saturating_sub(1).max(1).to_string(),
                )]);
            }
            ui.label(mono(format!("period {}", board.period)));
            if ui
                .add_enabled(presentation.can_edit, egui::Button::new("+"))
                .clicked()
            {
                entries = Some(vec![entry(
                    "period",
                    &board.period.saturating_add(1).to_string(),
                )]);
            }
            let clock_label = if board.clock.running {
                l.text(Msg::ScoreboardStopClock)
            } else {
                l.text(Msg::ScoreboardStartClock)
            };
            if ui
                .add_enabled(presentation.can_edit, egui::Button::new(clock_label))
                .clicked()
            {
                entries = Some(vec![entry(
                    "clock.running",
                    if board.clock.running { "false" } else { "true" },
                )]);
            }
            if board.shot_clock.is_some()
                && ui
                    .add_enabled(
                        presentation.can_edit,
                        egui::Button::new(l.text(Msg::ScoreboardStartShot)),
                    )
                    .clicked()
            {
                entries = Some(vec![entry("shot_clock.running", "true")]);
            }
            if ui
                .add_enabled(
                    presentation.can_edit,
                    egui::Button::new(l.text(Msg::ScoreboardResetScores)),
                )
                .clicked()
            {
                entries = Some(vec![entry("home.score", "0"), entry("away.score", "0")]);
            }
        });
        if let Some(entries) = entries {
            let _ = push_title_intent(
                state,
                intents,
                TitleIntent::ScoreboardAction {
                    input: title,
                    expected_revision: board.revision,
                    entries,
                },
            );
        }
    }

    /// GX-005 daemon preview state (Protocol 2.181): stage the row draft,
    /// inspect the staged changes, then commit or discard them.
    #[allow(clippy::too_many_lines)] // one preview-state block
    fn draw_preview_state_section(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        intents: &mut Vec<StudioIntent>,
    ) {
        let title = presentation.title;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    presentation.can_edit,
                    egui::Button::new(l.text(Msg::TitlePreviewStage)),
                )
                .hint(
                    l.text(Msg::TitlePreviewStageHover),
                    Msg::ReasonNoEditProject.en(),
                )
                .clicked()
            {
                match parse_title_row_draft(&self.row_draft) {
                    Ok(values) if !values.is_empty() => {
                        let stage_intent = TitleIntent::StageTitlePreview {
                            input: title,
                            values,
                            policy: if self.row_keep_live {
                                fm_protocol::TitlePreviewPolicy::KeepLiveOnError
                            } else {
                                fm_protocol::TitlePreviewPolicy::RequireComplete
                            },
                        };
                        match push_title_intent(state, intents, stage_intent) {
                            Ok(()) => {
                                let _ = push_title_intent(
                                    state,
                                    intents,
                                    TitleIntent::RequestTitlePreviewState { input: title },
                                );
                            }
                            Err(refusal) => {
                                self.row_preview = Some(refusal.text(l).to_owned());
                            }
                        }
                    }
                    Ok(_) | Err(()) => {
                        self.row_preview = Some(l.text(Msg::TitleRowEmpty).to_owned());
                    }
                }
            }
            if ui
                .button(l.text(Msg::TitlePreviewInspect))
                .on_hover_text(l.text(Msg::TitlePreviewInspectHover))
                .clicked()
            {
                let _ = push_title_intent(
                    state,
                    intents,
                    TitleIntent::RequestTitlePreviewState { input: title },
                );
            }
        });
        if let Some((_, message)) = state
            .title_preview_state_error
            .as_ref()
            .filter(|(failed, _)| *failed == title)
        {
            ui.label(
                RichText::new(l.format(Msg::TitlePreviewError, &[("error", Arg::Str(message))]))
                    .small()
                    .color(AMBER),
            );
        }
        let Some(preview) = state.title_preview_states.get(&title) else {
            return;
        };
        let policy = match preview.policy {
            fm_protocol::TitlePreviewPolicy::RequireComplete => {
                l.text(Msg::TitlePreviewRequireComplete)
            }
            fm_protocol::TitlePreviewPolicy::KeepLiveOnError => l.text(Msg::TitlePreviewKeepLive),
        };
        let staged = if preview.staged.is_some() {
            l.text(Msg::TitlePreviewStaged)
        } else {
            l.text(Msg::TitlePreviewUnstaged)
        };
        ui.label(
            RichText::new(l.format(
                Msg::TitlePreviewState,
                &[
                    ("revision", Arg::Plain(preview.preview_revision)),
                    ("field_revision", Arg::Plain(preview.title_field_revision)),
                    ("policy", Arg::Str(policy)),
                    ("staged", Arg::Str(staged)),
                ],
            ))
            .small()
            .color(muted_color()),
        );
        let live_values = preview
            .live
            .iter()
            .map(|value| format!("{}={}", value.field, preview_bound_text(&value.value)))
            .collect::<Vec<_>>()
            .join(", ");
        let live_text = if live_values.is_empty() {
            "—"
        } else {
            &live_values
        };
        ui.label(
            RichText::new(l.format(Msg::TitlePreviewLive, &[("values", Arg::Str(live_text))]))
                .small()
                .color(muted_color()),
        );
        if let Some(staged) = &preview.staged {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        presentation.can_edit,
                        egui::Button::new(l.text(Msg::TitlePreviewCommit)),
                    )
                    .hint(
                        l.text(Msg::TitlePreviewCommitHover),
                        Msg::ReasonNoEditProject.en(),
                    )
                    .clicked()
                {
                    let commit = TitleIntent::CommitTitlePreview {
                        input: title,
                        base_revision: presentation.live_revision,
                        require: if presentation.on_air {
                            fm_protocol::TitleAirRequirement::OnAir
                        } else {
                            fm_protocol::TitleAirRequirement::OffAir
                        },
                    };
                    if push_title_intent(state, intents, commit).is_ok() {
                        let _ = push_title_intent(
                            state,
                            intents,
                            TitleIntent::RequestTitlePreviewState { input: title },
                        );
                    }
                }
                if ui
                    .add_enabled(
                        presentation.can_edit,
                        egui::Button::new(l.text(Msg::TitlePreviewDiscard)),
                    )
                    .hint(
                        l.text(Msg::TitlePreviewDiscardHover),
                        Msg::ReasonNoEditProject.en(),
                    )
                    .clicked()
                    && push_title_intent(
                        state,
                        intents,
                        TitleIntent::DiscardTitlePreview { input: title },
                    )
                    .is_ok()
                {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::RequestTitlePreviewState { input: title },
                    );
                }
            });
            for change in &staged.changes {
                let line = match change {
                    fm_protocol::TitlePreviewChange::Added { field, value } => l.format(
                        Msg::TitlePreviewAdded,
                        &[
                            ("field", Arg::Str(field)),
                            ("value", Arg::Str(&preview_bound_text(value))),
                        ],
                    ),
                    fm_protocol::TitlePreviewChange::Removed { field, previous } => l.format(
                        Msg::TitlePreviewRemoved,
                        &[
                            ("field", Arg::Str(field)),
                            ("value", Arg::Str(&preview_bound_text(previous))),
                        ],
                    ),
                    fm_protocol::TitlePreviewChange::Changed {
                        field,
                        previous,
                        value,
                    } => l.format(
                        Msg::TitlePreviewChanged,
                        &[
                            ("field", Arg::Str(field)),
                            ("previous", Arg::Str(&preview_bound_text(previous))),
                            ("value", Arg::Str(&preview_bound_text(value))),
                        ],
                    ),
                };
                ui.label(RichText::new(line).small().color(muted_color()));
            }
        }
    }

    fn draw_conflict_banner(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        presentation: &TitleEditorPresentation,
    ) {
        let title = presentation.title;
        banner(ui, AMBER, l.text(Msg::TitleConflictBanner));
        ui.horizontal(|ui| {
            let half = ((ui.available_width() - 6.0) / 2.0).max(60.0);
            let blocked = presentation
                .pending
                .then_some(TitleRefusal::Pending.english());
            if console_key(
                ui,
                l.text(Msg::TitleRebase),
                half,
                blocked.is_none(),
                KeyTone::Accent,
            )
            .hint(
                l.text(Msg::TitleRebaseHover),
                blocked.unwrap_or(Msg::ReasonStateDisallows.en()),
            )
            .clicked()
            {
                let _ = self.editor.rebase(title);
            }
            if console_key(
                ui,
                l.text(Msg::TitleDiscardAll),
                half,
                true,
                KeyTone::Neutral,
            )
            .hint(l.text(Msg::TitleDiscardAllHover), "")
            .clicked()
            {
                let _ = self.editor.discard_all(title);
            }
        });
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)] // one field card: header, input, notes
    fn draw_field(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        field: &FieldPresentation,
        web: Option<bool>,
        intents: &mut Vec<StudioIntent>,
    ) {
        let title = presentation.title;
        let can_edit = presentation.can_edit;
        let marker = if field.error.is_some() {
            ERROR
        } else if field.dirty {
            accent_color()
        } else {
            Color32::TRANSPARENT
        };
        let top = ui.cursor().min;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(&field.name)
                    .size(crate::theme::legible(11.5))
                    .strong()
                    .color(text_color()),
            );
            ui.label(
                RichText::new(l.text(field_type_label(field.field_type)))
                    .size(crate::theme::legible(9.0))
                    .extra_letter_spacing(0.8)
                    .color(muted_color()),
            );
            // The template's browser exposure: a project edit every title
            // naming the template follows.
            if let Some(exposed) = web {
                let mut checked = exposed;
                let response = ui
                    .add_enabled(
                        can_edit,
                        egui::Checkbox::new(
                            &mut checked,
                            RichText::new(l.text(Msg::TitleFieldWeb))
                                .size(crate::theme::legible(10.0))
                                .color(text_dim_color()),
                        ),
                    )
                    .hint(
                        l.text(Msg::TitleFieldWebHover),
                        Msg::ReasonNoEditProject.en(),
                    );
                if response.changed() {
                    let _ = push_title_intent(
                        state,
                        intents,
                        TitleIntent::SetTitleFieldExposure {
                            input: title,
                            field: field.id,
                            exposed: checked,
                        },
                    );
                }
            }
            if field.changed_upstream && !field.dirty {
                ui.label(
                    RichText::new("•")
                        .size(crate::theme::legible(9.0))
                        .color(AMBER),
                )
                .on_hover_text(l.text(Msg::TitleFieldChanged));
            }
            if field.dirty {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            Button::new(
                                RichText::new(l.text(Msg::TitleFieldDiscard))
                                    .size(crate::theme::legible(10.5)),
                            )
                            .min_size(Vec2::new(0.0, 18.0)),
                        )
                        .on_hover_text(l.text(Msg::TitleFieldDiscardHover))
                        .clicked()
                    {
                        let _ = self.editor.discard_field(title, field.id);
                    }
                    ui.label(
                        RichText::new(l.text(Msg::TitleEdited))
                            .size(crate::theme::legible(9.0))
                            .extra_letter_spacing(0.8)
                            .color(accent_color()),
                    );
                });
            }
        });
        self.draw_field_input(ui, l, title, can_edit, field);
        let bottom = ui.min_rect().max.y;
        if marker != Color32::TRANSPARENT {
            let bar = egui::Rect::from_min_max(
                pos2(top.x - 6.0, top.y + 1.0),
                pos2(top.x - 4.0, bottom - 1.0),
            );
            ui.painter().rect_filled(bar, CornerRadius::same(1), marker);
        }
        if let Some(error) = field.error {
            ui.label(
                RichText::new(field_error_text(l, error))
                    .size(crate::theme::legible(10.5))
                    .color(ERROR),
            );
        }
        if let Some(conflict) = &field.conflict {
            Frame::new()
                .fill(AMBER.gamma_multiply(0.06))
                .stroke(Stroke::new(1.0, AMBER.gamma_multiply(0.35)))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    compare_row(
                        ui,
                        l.text(Msg::TitleMine),
                        accent_color(),
                        Some(&field.input),
                        None,
                    );
                    let theirs = conflict.theirs.as_ref().map(format_field_value);
                    compare_row(
                        ui,
                        l.text(Msg::TitleTheirs),
                        AMBER,
                        theirs.as_deref(),
                        conflict.theirs.as_ref(),
                    );
                });
        }
        ui.add_space(3.0);
    }

    /// The read-only In / Hold / Out strip of the selected title, with a
    /// playhead from the newest `title_phases` record run on at the show's
    /// frame rate (GX-006). Drawn once the template's animation is known.
    // One painted strip; frame counts stay far below 2^52 and pixel
    // widths far below f32's range.
    #[allow(
        clippy::too_many_lines,
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn draw_timeline(&mut self, ui: &mut Ui, l: Locale, state: &StudioUiState, title: InputId) {
        let Some(project) = state.project_state.as_ref() else {
            return;
        };
        let Some(status) = project.titles().iter().find(|status| status.input == title) else {
            return;
        };
        let Some(animation) = status.animation.as_ref() else {
            return;
        };
        let now = ui.input(|input| input.time);
        let phases = state.title_phases.as_ref();
        if let Some(phases) = phases
            && self
                .phases_seen
                .is_none_or(|(frame, _)| frame != phases.frame)
        {
            self.phases_seen = Some((phases.frame, OrderedTime(now)));
        }
        let wire = fm_protocol::WireInputId::from_domain(title);
        let live = phases.and_then(|phases| {
            phases
                .titles
                .iter()
                .find(|item| item.input == wire)
                .map(|item| (phases.frame, item))
        });
        let fps = f64::from(project.frame_rate().numerator())
            / f64::from(project.frame_rate().denominator().max(1));
        // Engine frames since the record, while the record is the newest.
        let elapsed = match (live, self.phases_seen) {
            (Some((frame, _)), Some((seen, OrderedTime(at)))) if seen == frame => {
                ((now - at).max(0.0) * fps).floor()
            }
            _ => 0.0,
        };
        let (phase, phase_frame, phase_frames, timeline, frame) = live.map_or(
            (
                status.phase,
                status.phase_frame,
                status.phase_frames,
                None,
                None,
            ),
            |(frame, item)| {
                (
                    item.phase,
                    item.phase_frame,
                    item.phase_frames,
                    item.timeline,
                    Some(frame),
                )
            },
        );
        let rate = animation.clip.timebase().rate();
        let seconds = |frames: u32| {
            f64::from(frames) * f64::from(rate.denominator()) / f64::from(rate.numerator().max(1))
        };
        let (in_s, out_s) = (
            seconds(animation.clip.in_frames()),
            seconds(animation.clip.out_frames()),
        );
        let width = ui.available_width().max(120.0);
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::hover());
        let painter = ui.painter_at(rect);
        let ends = width * 0.55;
        let total = in_s + out_s;
        let (in_w, out_w) = if total > 0.0 {
            let share = |part: f64| (f64::from(ends) * part / total) as f32;
            (
                if in_s > 0.0 {
                    share(in_s).max(18.0)
                } else {
                    0.0
                },
                if out_s > 0.0 {
                    share(out_s).max(18.0)
                } else {
                    0.0
                },
            )
        } else {
            (0.0, 0.0)
        };
        let hold_w = (width - in_w - out_w).max(24.0);
        let shown = timeline.map(|timeline| timeline.shown);
        let tone = match shown {
            Some(fm_protocol::TitleShownOn::Preview) => crate::theme::PREVIEW,
            _ => PROGRAM,
        };
        let active = phase != fm_protocol::TitlePhase::Idle || shown.is_some();
        let segments = [
            (rect.min.x, in_w, Msg::AnimPhaseIn),
            (rect.min.x + in_w, hold_w, Msg::AnimPhaseHold),
            (rect.min.x + in_w + hold_w, out_w, Msg::AnimPhaseOut),
        ];
        for (index, (x, w, label)) in segments.into_iter().enumerate() {
            if w <= 0.0 {
                continue;
            }
            let segment = egui::Rect::from_min_size(pos2(x, rect.min.y), Vec2::new(w - 1.0, 18.0));
            let current = active
                && matches!(
                    (index, phase),
                    (0, fm_protocol::TitlePhase::In)
                        | (
                            1,
                            fm_protocol::TitlePhase::Hold | fm_protocol::TitlePhase::Idle
                        )
                        | (2, fm_protocol::TitlePhase::Out)
                );
            painter.rect_filled(
                segment,
                CornerRadius::same(2),
                if current {
                    tone.gamma_multiply(0.35)
                } else {
                    graphite_color()
                },
            );
            if w >= 26.0 {
                painter.text(
                    segment.center(),
                    egui::Align2::CENTER_CENTER,
                    l.text(label),
                    FontId::proportional(crate::theme::legible(9.0)),
                    if current { text_color() } else { muted_color() },
                );
            }
        }
        // The playhead: through In or Out by phase progress, mid-Hold while
        // the title holds or shows without a take.
        if active {
            let progress = |w: f32| {
                if phase_frames == 0 {
                    w
                } else {
                    let at = (phase_frame as f64 + elapsed).min(phase_frames as f64);
                    w * (at / phase_frames as f64) as f32
                }
            };
            let x = match phase {
                fm_protocol::TitlePhase::In => rect.min.x + progress(in_w),
                fm_protocol::TitlePhase::Out => rect.min.x + in_w + hold_w + progress(out_w),
                fm_protocol::TitlePhase::Hold | fm_protocol::TitlePhase::Idle => {
                    rect.min.x + in_w + hold_w / 2.0
                }
            };
            painter.line_segment(
                [pos2(x, rect.min.y - 1.0), pos2(x, rect.max.y + 1.0)],
                Stroke::new(2.0, tone),
            );
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        response.on_hover_text(l.text(Msg::TitleTimelineHover));
        // How long it has been shown, from the timeline's start frame.
        let caption_text = match (timeline, frame) {
            (Some(timeline), Some(frame)) => {
                let shown_frames = (frame as f64 + elapsed - timeline.since_frame as f64).max(0.0);
                let tenths = (shown_frames / fps.max(1.0) * 10.0).floor() as u64;
                let seconds = format!("{}.{}", tenths / 10, tenths % 10);
                l.format(
                    if timeline.shown == fm_protocol::TitleShownOn::Preview {
                        Msg::TitleTimelinePreview
                    } else {
                        Msg::TitleTimelineAir
                    },
                    &[("seconds", Arg::Str(&seconds))],
                )
            }
            _ => l.text(Msg::TitleTimelineIdle).to_owned(),
        };
        ui.label(
            RichText::new(caption_text)
                .size(crate::theme::legible(10.0))
                .color(if active {
                    text_dim_color()
                } else {
                    muted_color()
                }),
        );
    }

    /// The field's input row: a colour picker for colours, then the text edit.
    fn draw_field_input(
        &mut self,
        ui: &mut Ui,
        l: Locale,
        title: InputId,
        can_edit: bool,
        field: &FieldPresentation,
    ) {
        let edit_reason = Msg::ReasonNoEditProject.en();
        let mut input = field.input.clone();
        let id = field_edit_id(title, field.id);
        let changed = ui
            .horizontal(|ui| {
                let mut changed = false;
                if field.field_type == FieldType::Color {
                    let shown = parse_field_input(FieldType::Color, &field.input)
                        .ok()
                        .or_else(|| field.live_value.clone());
                    let mut color = shown.as_ref().map_or(Color32::TRANSPARENT, swatch_color);
                    let response = ui
                        .add_enabled_ui(can_edit, |ui| {
                            egui::color_picker::color_edit_button_srgba(
                                ui,
                                &mut color,
                                egui::color_picker::Alpha::OnlyBlend,
                            )
                        })
                        .inner
                        .hint(l.text(Msg::TitleColorPickHover), edit_reason);
                    if response.changed() {
                        let [red, green, blue, alpha] = color.to_srgba_unmultiplied();
                        let _ = self.editor.set_value(
                            title,
                            field.id,
                            &TitleFieldValue::Color {
                                red,
                                green,
                                blue,
                                alpha,
                            },
                        );
                    }
                }
                let hint = match field.field_type {
                    FieldType::Color => l.text(Msg::TitleColorHint),
                    FieldType::Image => l.text(Msg::TitleImageHint),
                    FieldType::Text | FieldType::Number => "",
                };
                // As tall as the colour swatch and the console's keys, the
                // text centred, so a colour row is one even height.
                let mut edit = TextEdit::singleline(&mut input)
                    .id(id)
                    .hint_text(hint)
                    .desired_width(ui.available_width())
                    .margin(egui::Margin::symmetric(4, 5));
                if matches!(field.field_type, FieldType::Number | FieldType::Color) {
                    edit = edit.font(egui::TextStyle::Monospace);
                }
                let hover = l.text(match field.field_type {
                    FieldType::Text => Msg::TitleTextFieldHover,
                    FieldType::Number => Msg::TitleNumberFieldHover,
                    FieldType::Color => Msg::TitleColorFieldHover,
                    FieldType::Image => Msg::TitleImageFieldHover,
                });
                let response = ui.add_enabled(can_edit, edit).hint(hover, edit_reason);
                changed |= response.changed();
                changed
            })
            .inner;
        if changed {
            let _ = self.editor.set_input(title, field.id, &input);
        }
    }

    #[allow(clippy::too_many_lines)] // one row of console keys per action group
    fn draw_actions(
        &mut self,
        ui: &mut Ui,
        state: &StudioUiState,
        presentation: &TitleEditorPresentation,
        intents: &mut Vec<StudioIntent>,
    ) {
        let l = l10n::locale(ui.ctx());
        let title = presentation.title;
        let gap = 6.0;
        let full = ui.available_width();
        let half = ((full - gap) / 2.0).floor().max(60.0);
        let operation = |operation: TitleOperation| {
            presentation
                .operations
                .iter()
                .find(|candidate| candidate.operation == operation)
                .map_or(Err(TitleBlocked::NotReady), |candidate| candidate.state)
        };
        let mut request = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let preview_blocked = if presentation.stale {
                Some(TitleBlocked::Stale)
            } else if presentation
                .fields
                .iter()
                .any(|field| field.error.is_some())
            {
                Some(TitleBlocked::InvalidDraft)
            } else {
                None
            };
            let tone = if presentation.previewed {
                KeyTone::Accent
            } else {
                KeyTone::Neutral
            };
            if console_key(
                ui,
                l.text(Msg::TitlePreviewKey),
                half,
                preview_blocked.is_none(),
                tone,
            )
            .hint(
                l.text(Msg::TitlePreviewHover),
                preview_blocked.map_or("", |blocked| {
                    blocked_reason(blocked, TitleOperation::Take, state)
                }),
            )
            .clicked()
            {
                self.preview = self.editor.preview(title).ok();
            }
            request = request.or(operation_key(
                ui,
                l,
                TitleOperation::Save,
                operation(TitleOperation::Save),
                half,
                presentation,
                state,
            ));
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.label(field_label(l.text(Msg::TitleChannel)))
                .on_hover_text(l.text(Msg::TitleChannelHover));
            let mut channel = presentation.take_channel;
            egui::ComboBox::from_id_salt(("studio-title-channel", title.get().get()))
                .selected_text(RichText::new(format!("O{channel}")).size(12.0).strong())
                .width(58.0)
                .show_ui(ui, |ui| {
                    for number in 1_u8..=8 {
                        ui.selectable_value(&mut channel, number, format!("O{number}"))
                            .on_hover_text(l.format(
                                Msg::TitleChannelOptionHover,
                                &[("channel", Arg::Plain(number.into()))],
                            ));
                    }
                })
                .response
                .on_hover_text(l.text(Msg::TitleChannelHover));
            if channel != presentation.take_channel {
                let _ = self.editor.set_take_channel(title, channel);
            }
            let width = ui.available_width().max(60.0);
            request = request.or(operation_key(
                ui,
                l,
                TitleOperation::Take,
                operation(TitleOperation::Take),
                width,
                presentation,
                state,
            ));
        });
        if let Some(busy) = view_channel_busy(state.view.as_ref(), presentation.take_channel, title)
            && let Some(view) = state.view.as_ref()
        {
            ui.add(
                egui::Label::new(caption(l.format(
                    Msg::TitleChannelBusy,
                    &[
                        ("channel", Arg::Plain(u64::from(presentation.take_channel))),
                        ("name", Arg::Str(&label_for_input(l, view, busy))),
                    ],
                )))
                .wrap(),
            );
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for op in [TitleOperation::Update, TitleOperation::OffAir] {
                request = request.or(operation_key(
                    ui,
                    l,
                    op,
                    operation(op),
                    half,
                    presentation,
                    state,
                ));
            }
        });
        if let Some(op) = request
            && let Ok(command) = self.editor.request(title, op)
        {
            intents.push(StudioIntent::Title(command));
        }
    }
}

/// The empty-state title and detail when the editor knows no titles.
pub(crate) fn titles_empty_text(state: &StudioUiState) -> (Msg, Msg) {
    match &state.project_state {
        None => (Msg::TitlesNone, Msg::TitlesNotSynced),
        Some(project) if !project.titles().is_empty() => (Msg::TitlesNone, Msg::TitlesWaiting),
        Some(_) => (Msg::TitlesNone, Msg::TitlesNoneDetail),
    }
}

/// A title's air state from the desired and confirmed routing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TitleAirBadge {
    /// Desired on Program, in the desired manual transition, or keyed on a
    /// desired active overlay.
    OnAir,
    /// No longer desired on air, but still fading out or still shown by the
    /// confirmed (realized) routing.
    Clearing,
    Off,
}

impl TitleAirBadge {
    pub(crate) const fn label(self) -> Msg {
        match self {
            Self::OnAir => Msg::OverlayOnAir,
            Self::Clearing => Msg::OverlayClearing,
            Self::Off => Msg::TitleOff,
        }
    }

    pub(crate) const fn tone(self) -> Tone {
        match self {
            Self::OnAir => Tone::OnAir,
            Self::Clearing => Tone::Pending,
            Self::Off => Tone::Idle,
        }
    }
}

/// `desired_on_air` is the replicated rule the editor uses (a desired
/// overlay that is shown or still fading counts as on air).
pub(crate) fn title_air_badge(
    view: Option<&ClientView>,
    title: InputId,
    desired_on_air: bool,
) -> TitleAirBadge {
    let Some(view) = view else {
        return if desired_on_air {
            TitleAirBadge::OnAir
        } else {
            TitleAirBadge::Off
        };
    };
    let manual = match view.switcher.desired_manual_transition {
        fm_ui_model::ManualTransitionStatus::Active(transition) => {
            transition.from == title || transition.to == title
        }
        fm_ui_model::ManualTransitionStatus::Inactive => false,
    };
    let desired_active = view.switcher.desired.program == title
        || manual
        || view
            .desired_overlays
            .iter()
            .any(|overlay| overlay.active && overlay.source == Some(title));
    let realized_manual = match view.switcher.realized_manual_transition {
        fm_ui_model::ManualTransitionStatus::Active(transition) => {
            transition.from == title || transition.to == title
        }
        fm_ui_model::ManualTransitionStatus::Inactive => false,
    };
    let realized_shown = view.switcher.realized.program == title
        || realized_manual
        || view.realized_overlays.iter().any(|overlay| {
            overlay.source == Some(title) && (overlay.active || overlay.opacity > 0)
        });
    if desired_active {
        TitleAirBadge::OnAir
    } else if desired_on_air || realized_shown {
        TitleAirBadge::Clearing
    } else {
        TitleAirBadge::Off
    }
}

/// Where a title is desired on air: Program, or the lowest overlay channel
/// keying it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TitleLocation {
    Program,
    Overlay(u8),
}

pub(crate) fn title_location(view: Option<&ClientView>, title: InputId) -> Option<TitleLocation> {
    let view = view?;
    if view.switcher.desired.program == title {
        return Some(TitleLocation::Program);
    }
    view.desired_overlays
        .iter()
        .filter(|overlay| overlay.active && overlay.source == Some(title))
        .map(|overlay| overlay.channel)
        .min()
        .map(TitleLocation::Overlay)
}

fn location_text(l: Locale, location: TitleLocation) -> String {
    match location {
        TitleLocation::Program => l.text(Msg::TitleOnProgram).to_owned(),
        TitleLocation::Overlay(channel) => l.format(
            Msg::TitleOnChannel,
            &[("channel", Arg::Plain(u64::from(channel)))],
        ),
    }
}

/// Another source the take channel currently shows, which a Take replaces.
fn view_channel_busy(view: Option<&ClientView>, channel: u8, title: InputId) -> Option<InputId> {
    view?
        .desired_overlays
        .iter()
        .find(|overlay| overlay.channel == channel && overlay.active)
        .and_then(|overlay| overlay.source)
        .filter(|source| *source != title)
}

pub(crate) const fn field_type_label(field_type: FieldType) -> Msg {
    match field_type {
        FieldType::Text => Msg::FieldTypeText,
        FieldType::Number => Msg::FieldTypeNumber,
        FieldType::Color => Msg::FieldTypeColor,
        FieldType::Image => Msg::FieldTypeImage,
    }
}

/// An operation's key label and its enabled tooltip.
pub(crate) const fn operation_label(operation: TitleOperation) -> (Msg, Msg) {
    match operation {
        TitleOperation::Save => (Msg::TitleOpSave, Msg::TitleOpSaveHover),
        TitleOperation::Take => (Msg::TitleOpTake, Msg::TitleOpTakeHover),
        TitleOperation::Update => (Msg::TitleOpUpdate, Msg::TitleOpUpdateHover),
        TitleOperation::OffAir => (Msg::TitleOpOffAir, Msg::TitleOpOffAirHover),
    }
}

/// Why `operation` is unavailable, as catalog English for
/// [`Locale::tr`]. Connection and permission blocks name the same session
/// gate as every other console control.
pub(crate) fn blocked_reason(
    blocked: TitleBlocked,
    operation: TitleOperation,
    state: &StudioUiState,
) -> &'static str {
    let gate = title_gate(state);
    match blocked {
        TitleBlocked::NotReady => {
            let permission = match operation {
                TitleOperation::Save | TitleOperation::Update => ControlPermission::EditProject,
                TitleOperation::Take | TitleOperation::OffAir => ControlPermission::Transition,
            };
            gate.permission_refusal(permission)
                .map_or(Msg::ReasonStateDisallows.en(), |refusal| refusal.english())
        }
        TitleBlocked::NotPermitted => match operation {
            TitleOperation::Save | TitleOperation::Update => gate
                .permission_refusal(ControlPermission::EditProject)
                .map_or(Msg::ReasonNoEditProject.en(), |refusal| refusal.english()),
            TitleOperation::Take => {
                if gate
                    .permission_refusal(ControlPermission::Transition)
                    .is_some()
                {
                    Msg::ReasonNoTransition.en()
                } else {
                    Msg::ReasonNoEditProject.en()
                }
            }
            TitleOperation::OffAir => gate
                .permission_refusal(ControlPermission::Transition)
                .map_or(Msg::ReasonNoTransition.en(), |refusal| refusal.english()),
        },
        TitleBlocked::Pending => TitleRefusal::Pending.english(),
        TitleBlocked::Stale => Msg::TitleBlockedStale.en(),
        TitleBlocked::InvalidDraft => Msg::TitleBlockedInvalid.en(),
        TitleBlocked::ContentTooLarge => Msg::TitleRejTooLarge.en(),
        TitleBlocked::NotPreviewed => Msg::TitleBlockedNotPreviewed.en(),
        TitleBlocked::NoChanges => Msg::TitleBlockedNoChanges.en(),
        TitleBlocked::OnAir => TitleRefusal::OnAir.english(),
        TitleBlocked::OffAir => TitleRefusal::OffAir.english(),
    }
}

pub(crate) const fn rejection_label(reason: TitleRejection) -> Msg {
    match reason {
        TitleRejection::UnknownTitle => Msg::TitleRejUnknownTitle,
        TitleRejection::UnknownField(_) => Msg::TitleRejUnknownField,
        TitleRejection::DuplicateField(_) => Msg::TitleRejDuplicateField,
        TitleRejection::TypeMismatch { .. } => Msg::TitleRejTypeMismatch,
        TitleRejection::InvalidValue(_) => Msg::TitleRejInvalidValue,
        TitleRejection::InvalidFields => Msg::TitleRejInvalidFields,
        TitleRejection::ContentTooLarge => Msg::TitleRejTooLarge,
        TitleRejection::AlreadyOnAir => Msg::TitleRejAlreadyOnAir,
        TitleRejection::NotOnAir => Msg::TitleRejNotOnAir,
        TitleRejection::OnProgram => Msg::TitleRejOnProgram,
        TitleRejection::OnMultipleOverlays => Msg::TitleRejMultipleOverlays,
        TitleRejection::Locked => Msg::TitleRejLocked,
        TitleRejection::NotPermitted => Msg::TitleRejNotPermitted,
        TitleRejection::RevisionExhausted => Msg::TitleRejRevisionExhausted,
        TitleRejection::Other => Msg::TitleRejOther,
    }
}

pub(crate) fn rejected_text(l: Locale, reason: TitleRejection) -> String {
    l.format(
        Msg::TitleRejectedBanner,
        &[("reason", Arg::Str(l.text(rejection_label(reason))))],
    )
}

pub(crate) fn field_error_text(l: Locale, error: FieldError) -> String {
    let max = |msg, max_chars: usize| {
        l.format(
            msg,
            &[(
                "max",
                Arg::Count(u64::try_from(max_chars).unwrap_or(u64::MAX)),
            )],
        )
    };
    match error {
        FieldError::TextTooLong { max_chars } => max(Msg::FieldErrTextTooLong, max_chars),
        FieldError::InvalidNumber => l.text(Msg::FieldErrNumber).to_owned(),
        FieldError::InvalidColor => l.text(Msg::FieldErrColor).to_owned(),
        FieldError::EmptyImageAsset => l.text(Msg::FieldErrEmptyImage).to_owned(),
        FieldError::ImageAssetTooLong { max_chars } => max(Msg::FieldErrImageTooLong, max_chars),
        FieldError::TypeMismatch { expected, actual } => l.format(
            Msg::FieldErrTypeMismatch,
            &[
                (
                    "expected",
                    Arg::Str(&l.text(field_type_label(expected)).to_lowercase()),
                ),
                (
                    "actual",
                    Arg::Str(&l.text(field_type_label(actual)).to_lowercase()),
                ),
            ],
        ),
        FieldError::FieldRemoved => l.text(Msg::FieldErrRemoved).to_owned(),
    }
}

fn swatch_color(value: &TitleFieldValue) -> Color32 {
    match value {
        TitleFieldValue::Color {
            red,
            green,
            blue,
            alpha,
        } => Color32::from_rgba_unmultiplied(*red, *green, *blue, *alpha),
        _ => Color32::TRANSPARENT,
    }
}

/// The operator's name for a title: its input name as the input bank shows
/// it, else the template name the daemon reports.
pub(crate) fn title_display_name(
    l: Locale,
    view: Option<&ClientView>,
    title: InputId,
    template: &str,
) -> String {
    view.filter(|view| view.inputs.contains(&title))
        .map_or_else(
            || template.to_owned(),
            |view| label_for_input(l, view, title),
        )
}

/// One list row's facts.
struct TitleRow<'a> {
    entry: &'a TitleListEntry,
    name: String,
    badge: TitleAirBadge,
    location: Option<TitleLocation>,
    selected: bool,
}

impl<'a> TitleRow<'a> {
    fn new(
        l: Locale,
        entry: &'a TitleListEntry,
        view: Option<&ClientView>,
        selected: bool,
    ) -> Self {
        Self {
            entry,
            name: title_display_name(l, view, entry.title, &entry.name),
            badge: title_air_badge(view, entry.title, entry.on_air),
            location: title_location(view, entry.title),
            selected,
        }
    }

    /// The second line: where the title is on air, else its template.
    fn detail(&self, l: Locale) -> Option<String> {
        if self.badge == TitleAirBadge::OnAir
            && let Some(location) = self.location
        {
            return Some(location_text(l, location));
        }
        (!self.entry.name.eq_ignore_ascii_case(&self.name)).then(|| self.entry.name.clone())
    }
}

const TITLE_ROW_HEIGHT: f32 = 34.0;
const BADGE_WIDTH: f32 = 84.0;
/// Width of the `Animate…` key beside each title row.
const ANIMATE_KEY_WIDTH: f32 = 72.0;

/// The hover help of the `Animate…` key and menu item.
fn animate_hover(l: Locale) -> String {
    l10n::with_key(
        l,
        l.text(Msg::TitleAnimateHover),
        crate::studio_animation::ANIMATION_SHORTCUT,
    )
}

/// The `Animate…` key beside a title row.
fn animate_key(ui: &mut Ui, l: Locale) -> Response {
    ui.add(
        Button::new(
            RichText::new(l.text(Msg::TitleAnimate))
                .size(crate::theme::legible(10.5))
                .color(text_color()),
        )
        .min_size(Vec2::new(ANIMATE_KEY_WIDTH, TITLE_ROW_HEIGHT)),
    )
    .on_hover_text(animate_hover(l))
}

/// One fixed-height, clickable title row `width` wide: lamp, name, edit
/// markers, and the air badge.
fn draw_title_row(ui: &mut Ui, row: &TitleRow<'_>, width: f32) -> Response {
    let l = l10n::locale(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, TITLE_ROW_HEIGHT), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let tone = row.badge.tone();
        let fill = if response.hovered() {
            widget_hover_color()
        } else if row.selected {
            raised_color()
        } else {
            graphite_color()
        };
        painter.rect_filled(rect, CornerRadius::same(4), fill);
        let stroke = if response.has_focus() {
            Stroke::new(crate::theme::focus_ring_width(), accent_color())
        } else if row.selected {
            Stroke::new(1.5, accent_color().gamma_multiply(0.8))
        } else if tone == Tone::Idle {
            Stroke::new(crate::theme::line_width(), border_color())
        } else {
            Stroke::new(1.0, tone.color().gamma_multiply(0.55))
        };
        painter.rect_stroke(rect, CornerRadius::same(4), stroke, StrokeKind::Inside);
        paint_lamp(painter, pos2(rect.min.x + 12.0, rect.center().y), 3.5, tone);
        let badge_rect = egui::Rect::from_min_size(
            pos2(rect.max.x - 8.0 - BADGE_WIDTH, rect.center().y - 9.0),
            Vec2::new(BADGE_WIDTH, 18.0),
        );
        status_chip_painted(painter, badge_rect, row.badge.label().en(), tone);
        let mut markers = String::new();
        if row.entry.stale {
            markers.push_str(l.text(Msg::TitleConflict));
        } else if row.entry.dirty {
            markers.push_str(l.text(Msg::TitleEdited));
        }
        let marker_color = if row.entry.stale {
            AMBER
        } else {
            accent_color()
        };
        let marker = elided(
            painter,
            &markers,
            FontId::new(9.0, FontFamily::Proportional),
            marker_color,
            70.0,
        );
        let marker_x = badge_rect.min.x - 8.0 - marker.size().x;
        let name_width = (marker_x - (rect.min.x + 24.0) - 6.0).max(20.0);
        let name = elided(
            painter,
            &row.name,
            FontId::new(12.5, FontFamily::Proportional),
            text_color(),
            name_width,
        );
        let detail = row.detail(l);
        let name_y = if detail.is_some() {
            rect.min.y + 11.0
        } else {
            rect.center().y
        };
        painter.galley(
            pos2(rect.min.x + 24.0, name_y - name.size().y / 2.0),
            name,
            text_color(),
        );
        if let Some(detail) = detail {
            let detail = elided(
                painter,
                &detail,
                FontId::new(9.5, FontFamily::Proportional),
                text_dim_color(),
                name_width,
            );
            painter.galley(
                pos2(rect.min.x + 24.0, rect.min.y + 24.0 - detail.size().y / 2.0),
                detail,
                text_dim_color(),
            );
        }
        if !markers.is_empty() {
            painter.galley(
                pos2(marker_x, rect.center().y - marker.size().y / 2.0),
                marker,
                marker_color,
            );
        }
    }
    response.on_hover_text(l.format(Msg::TitleRowHover, &[("name", Arg::Str(&row.name))]))
}

fn draw_editor_header(
    ui: &mut Ui,
    l: Locale,
    presentation: &TitleEditorPresentation,
    badge: TitleAirBadge,
    view: Option<&ClientView>,
) {
    let name = title_display_name(l, view, presentation.title, &presentation.name);
    ui.horizontal(|ui| {
        ui.add(
            egui::Label::new(RichText::new(&name).size(13.5).strong().color(text_color()))
                .truncate(),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                mono(l.format(
                    Msg::RevisionShort,
                    &[("revision", Arg::Plain(presentation.live_revision))],
                ))
                .size(crate::theme::legible(10.5))
                .color(muted_color()),
            );
            crate::theme::status_chip(ui, badge.label().en(), badge.tone(), BADGE_WIDTH);
            if badge == TitleAirBadge::OnAir
                && let Some(location) = title_location(view, presentation.title)
            {
                ui.label(
                    RichText::new(location_text(l, location))
                        .size(crate::theme::legible(10.5))
                        .color(text_dim_color()),
                );
            }
        });
    });
    if !name.eq_ignore_ascii_case(&presentation.name) {
        ui.label(caption(&presentation.name));
    }
}

/// A full-width tinted notice line.
fn banner(ui: &mut Ui, color: Color32, text: &str) {
    Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.5)))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .size(crate::theme::legible(11.0))
                        .color(color),
                )
                .wrap(),
            );
        });
}

/// `MINE  value` / `THEIRS  value` in a conflict comparison.
fn compare_row(
    ui: &mut Ui,
    label: &str,
    color: Color32,
    value: Option<&str>,
    swatch: Option<&TitleFieldValue>,
) {
    ui.horizontal(|ui| {
        fixed_column(ui, 52.0, |ui| {
            ui.label(
                RichText::new(label)
                    .size(crate::theme::legible(9.5))
                    .strong()
                    .extra_letter_spacing(0.8)
                    .color(color),
            );
        });
        if let Some(TitleFieldValue::Color { .. }) = swatch {
            paint_swatch(ui, swatch.map_or(Color32::TRANSPARENT, swatch_color));
        }
        match value {
            Some(value) => ui.add(
                egui::Label::new(
                    RichText::new(value)
                        .size(crate::theme::legible(11.0))
                        .color(text_color()),
                )
                .truncate(),
            ),
            None => ui.label(
                RichText::new(l10n::locale(ui.ctx()).text(Msg::TitleFieldRemovedValue))
                    .size(crate::theme::legible(11.0))
                    .italics()
                    .color(muted_color()),
            ),
        };
    });
}

/// A leading-aligned column of fixed width, so rows line up.
fn fixed_column(ui: &mut Ui, width: f32, add_contents: impl FnOnce(&mut Ui)) {
    let height = ui.spacing().interact_size.y.min(16.0);
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        l10n::leading_layout(l10n::locale(ui.ctx())),
        |ui| {
            ui.set_min_width(width);
            add_contents(ui);
        },
    );
}

fn paint_swatch(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(2), MONITOR_BLACK);
    painter.rect_filled(rect, CornerRadius::same(2), color);
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(crate::theme::line_width(), border_strong_color()),
        StrokeKind::Inside,
    );
}

/// The armed values a Take or Update would air.
fn draw_preview(ui: &mut Ui, l: Locale, preview: &TitlePreview) {
    Frame::new()
        .fill(accent_color().gamma_multiply(0.06))
        .stroke(Stroke::new(1.0, accent_color().gamma_multiply(0.4)))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(l.text(Msg::TitlePreviewed))
                        .size(crate::theme::legible(9.5))
                        .strong()
                        .extra_letter_spacing(1.0)
                        .color(accent_color()),
                );
                ui.label(caption(l.text(Msg::TitlePreviewHeading)));
            });
            for field in &preview.fields {
                ui.horizontal(|ui| {
                    fixed_column(ui, 96.0, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&field.name)
                                    .size(crate::theme::legible(10.5))
                                    .color(text_dim_color()),
                            )
                            .truncate(),
                        );
                    });
                    if matches!(field.value, TitleFieldValue::Color { .. }) {
                        paint_swatch(ui, swatch_color(&field.value));
                    }
                    let draft = field.source == PreviewSource::Draft;
                    let mut text = format_field_value(&field.value);
                    if draft {
                        let _ = write!(text, "  · {}", l.text(Msg::TitleFromDraft));
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(text)
                                .size(crate::theme::legible(11.0))
                                .color(if draft { accent_color() } else { text_color() }),
                        )
                        .truncate(),
                    );
                });
            }
        });
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KeyTone {
    Neutral,
    Accent,
    /// Lit red: an on-air action on an on-air title.
    OnAir,
    Amber,
}

/// A fixed-size console key; disabled keys keep their size and dim.
fn console_key(ui: &mut Ui, text: &str, width: f32, enabled: bool, tone: KeyTone) -> Response {
    let (fill, stroke) = match tone {
        KeyTone::Neutral => (crate::theme::widget_color(), border_strong_color()),
        KeyTone::Accent => (ACCENT_FILL, accent_color().gamma_multiply(0.7)),
        KeyTone::OnAir => (PROGRAM_FILL, PROGRAM.gamma_multiply(0.8)),
        KeyTone::Amber => (AMBER_FILL, AMBER.gamma_multiply(0.7)),
    };
    let (fill, stroke) = if enabled {
        (fill, stroke)
    } else {
        (crate::theme::widget_color(), border_color())
    };
    ui.add_enabled(
        enabled,
        Button::new(
            RichText::new(text.to_uppercase())
                .size(crate::theme::legible(11.0))
                .strong()
                .extra_letter_spacing(0.6)
                .color(text_color()),
        )
        .truncate()
        .fill(fill)
        .stroke(Stroke::new(crate::theme::line_width(), stroke))
        .corner_radius(CornerRadius::same(crate::theme::RADIUS))
        .min_size(Vec2::new(width, 26.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Draws one operation key with its enabled or blocked tooltip and returns
/// the operation when clicked.
fn operation_key(
    ui: &mut Ui,
    l: Locale,
    operation: TitleOperation,
    availability: Result<(), TitleBlocked>,
    width: f32,
    presentation: &TitleEditorPresentation,
    state: &StudioUiState,
) -> Option<TitleOperation> {
    let (label, hover) = operation_label(operation);
    let enabled = availability.is_ok();
    let tone = match operation {
        TitleOperation::Take | TitleOperation::Update => KeyTone::Accent,
        TitleOperation::OffAir if presentation.on_air => KeyTone::OnAir,
        TitleOperation::Save if presentation.dirty => KeyTone::Amber,
        TitleOperation::Save | TitleOperation::OffAir => KeyTone::Neutral,
    };
    let action = if operation == TitleOperation::Take {
        l.format(
            hover,
            &[("channel", Arg::Plain(u64::from(presentation.take_channel)))],
        )
    } else {
        l.text(hover).to_owned()
    };
    let reason = availability
        .err()
        .map_or("", |blocked| blocked_reason(blocked, operation, state));
    let response = console_key(ui, l.text(label), width, enabled, tone).hint(&action, reason);
    response.clicked().then_some(operation)
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{
        EngineIdentity, FadeToBlackPosition, FadeToBlackState, InputStatus, OverlayBorderPreset,
        OverlayPositionPreset, OverlayTransitionKind, RecordingStatus, SnapshotMessage,
        TitleFieldStatus, TitleStateMessage, TitleSummary, WireInputId, WireRecorderSlot,
        WireTitleFieldId,
    };
    use fm_types::ProjectId;
    use fm_ui_model::i18n::Language;
    use fm_ui_model::title_editor::{TitleCommandBody, TitleSnapshot};
    use fm_ui_model::{ClientModel, OverlayStatus, ProjectSnapshot};

    use super::*;
    use crate::{StudioConnectionStatus, StudioShell};

    const TITLE: u128 = 3;
    const ES: Locale = Locale::new(Language::Spanish);

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn field(value: u128) -> WireTitleFieldId {
        WireTitleFieldId::new(NonZeroU128::new(value).unwrap())
    }

    fn overlays() -> Vec<OverlayStatus> {
        (1..=8)
            .map(|channel| OverlayStatus {
                channel,
                source: None,
                active: false,
                opacity: 0,
                transition: OverlayTransitionKind::Cut,
                duration_frames: 1,
                position: OverlayPositionPreset::FullFrame,
                border: OverlayBorderPreset::None,
                queued_sources: Vec::new(),
                included_outputs: Vec::new(),
            })
            .collect()
    }

    fn keyed(source: u128, active: bool, opacity: u8) -> Vec<OverlayStatus> {
        let mut overlays = overlays();
        overlays[1].source = Some(input(source));
        overlays[1].active = active;
        overlays[1].opacity = opacity;
        overlays
    }

    /// A synchronized model whose input 3 is a complete title with text,
    /// number, colour, and image fields; overlay channel 2 shows
    /// `desired`/`realized`.
    #[allow(clippy::too_many_lines)] // one protocol fixture
    fn model(desired: Vec<OverlayStatus>, realized: Vec<OverlayStatus>) -> ClientModel {
        let project = ProjectId::new(NonZeroU128::new(1).unwrap());
        let fade = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        let wire = WireInputId::from_domain;
        let names = ["Camera", "Slides", "Lower third"];
        let protocol = |overlays: Vec<OverlayStatus>| {
            overlays
                .into_iter()
                .map(|overlay| fm_protocol::OverlayStatus {
                    channel: fm_protocol::WireOverlayChannelId::new(overlay.channel).unwrap(),
                    source: overlay.source.map(wire),
                    active: overlay.active,
                    opacity: overlay.opacity,
                    transition: overlay.transition,
                    duration_frames: overlay.duration_frames,
                    position: overlay.position,
                    border: overlay.border,
                    queued_sources: Vec::new(),
                    included_outputs: Vec::new(),
                })
                .collect::<Vec<_>>()
        };
        let snapshot = SnapshotMessage {
            production_clocks: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: fm_protocol::FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: Vec::new(),
            frozen_inputs: Vec::new(),
            display_outputs: Vec::new(),
            display_output_states: Vec::new(),
            network_streams: Vec::new(),
            system_audio_inputs: Vec::new(),
            screen_capture_inputs: Vec::new(),
            capture_inputs: Vec::new(),
            engine: EngineIdentity {
                engine_id: "e".into(),
                state_epoch: 1,
                log_id: "l".into(),
            },
            revision: 10,
            show_name: "Show".into(),
            inputs: (1..=3)
                .map(|value| InputStatus {
                    input: wire(input(value)),
                    name: names[usize::try_from(value).unwrap() - 1].into(),
                    lifecycle: fm_protocol::InputLifecycleStatus::default(),
                })
                .collect(),
            outputs: Vec::new(),
            input_audio_strips: (1..=3)
                .map(|value| fm_protocol::InputAudioStripStatus {
                    pan_basis_points: 0,
                    group: None,
                    input: wire(input(value)),
                    gain_millidb: 0,
                    balance_basis_points: 0,
                    muted: false,
                    soloed: false,
                    follow_video: true,
                    delay_samples: 0,
                    sends: fm_types::audio_bus::AudioSends::MASTER,
                })
                .collect(),
            desired_program: wire(input(1)),
            desired_preview: wire(input(2)),
            realized_program: wire(input(1)),
            realized_preview: wire(input(2)),
            desired_manual_transition: fm_protocol::ManualTransitionStatus::Inactive,
            realized_manual_transition: fm_protocol::ManualTransitionStatus::Inactive,
            desired_fade_to_black: fade,
            realized_fade_to_black: fade,
            stingers: Vec::new(),
            streams: Vec::new(),
            recordings: [1, 2]
                .map(|slot| RecordingStatus {
                    recorder: WireRecorderSlot::new(slot).unwrap(),
                    desired_active: false,
                })
                .to_vec(),
            desired_overlays: protocol(desired),
            realized_overlays: protocol(realized),
            edit_locks: fm_protocol::EditLockStatus::default(),
            edit_history: fm_protocol::EditHistoryStatus::EMPTY,
            titles: vec![TitleSummary {
                input: wire(input(TITLE)),
                field_revision: 2,
            }],
            scenes: Vec::new(),
            layout_scenes: Vec::new(),
            frame_rate: fm_types::FrameRate::new(30, 1).unwrap(),
            playlist_follows: false,
            grade_states: 0,
            animation_preset_states: 0,
            media_states: 0,
            paged_states: 0,
            cue_list_states: 0,
            script_states: 0,
            shortcut_states: 0,
            still_states: 0,
            media_list_states: 0,
            input_categories: Vec::new(),
            transition_favorites: fm_protocol::TransitionFavoriteStatus::defaults(),
            stream_targets: Vec::new(),
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
            transitions_in_flight: Vec::new(),
        };
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(project, snapshot))
            .unwrap();
        model
            .apply_title_state(TitleStateMessage {
                revision: 10,
                input: WireInputId::from_domain(input(TITLE)),
                name: "Lower third".into(),
                field_revision: 2,
                phase: fm_protocol::TitlePhase::Idle,
                phase_frame: 0,
                phase_frames: 0,
                timeline: None,
                fields: vec![
                    TitleFieldStatus {
                        field: field(1),
                        name: "Name".into(),
                        value: TitleFieldValue::Text("Ana".into()),
                        exposed: true,
                        revision: 0,
                    },
                    TitleFieldStatus {
                        field: field(2),
                        name: "Score".into(),
                        value: TitleFieldValue::Number(4),
                        exposed: true,
                        revision: 0,
                    },
                    TitleFieldStatus {
                        field: field(3),
                        name: "Bar".into(),
                        value: TitleFieldValue::Color {
                            red: 0x11,
                            green: 0x22,
                            blue: 0x33,
                            alpha: 0xFF,
                        },
                        exposed: true,
                        revision: 0,
                    },
                    TitleFieldStatus {
                        field: field(4),
                        name: "Logo".into(),
                        value: TitleFieldValue::Image {
                            asset_uri: "asset://logo.png".into(),
                        },
                        exposed: true,
                        revision: 0,
                    },
                ],
            })
            .unwrap();
        model
    }

    fn ready_state(model: &ClientModel, edit: bool, air: bool) -> StudioUiState {
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready)
            .with_view(model.view().unwrap())
            .with_switcher_permissions(true, air)
            .with_edit_project_permission(edit);
        state.project_state = model.state().cloned();
        state.title_access = TitleAccess::new(true, edit, air);
        state
    }

    fn synced(state: &StudioUiState) -> TitlesPanel {
        let mut panel = TitlesPanel::default();
        panel.sync(state);
        panel
    }

    fn blocked(panel: &TitlesPanel, operation: TitleOperation) -> Result<(), TitleBlocked> {
        panel
            .editor()
            .presentation(input(TITLE))
            .unwrap()
            .operations
            .iter()
            .find(|candidate| candidate.operation == operation)
            .unwrap()
            .state
    }

    #[test]
    fn access_needs_synchronized_control_and_keeps_permissions_while_reconnecting() {
        let model = model(overlays(), overlays());
        let ready = ready_state(&model, true, false);
        let access = title_access(&ready, TitleAccess::default());
        assert!(access.is_ready() && access.can_edit() && !access.can_air());

        // Ready without synchronized state cannot send.
        let mut unsynced = ready.clone();
        unsynced.project_state = None;
        assert!(!title_access(&unsynced, TitleAccess::default()).is_ready());

        // Reconnecting drops readiness but keeps the granted permissions,
        // so drafts stay editable.
        let mut lost = StudioUiState::new(StudioConnectionStatus::Backoff);
        lost.title_access = TitleAccess::new(false, false, false);
        let kept = title_access(&lost, access);
        assert!(!kept.is_ready() && kept.can_edit() && !kept.can_air());
    }

    #[test]
    fn panel_gates_each_operation_by_session_permission_and_draft_state() {
        let model = model(overlays(), overlays());
        // An operator without edit_project may air but not edit.
        let state = ready_state(&model, false, true);
        let mut panel = synced(&state);
        assert_eq!(
            panel
                .editor()
                .list()
                .first()
                .map(|entry| entry.name.as_str()),
            Some("Lower third")
        );
        assert_eq!(
            blocked(&panel, TitleOperation::Save),
            Err(TitleBlocked::NotPermitted)
        );
        assert_eq!(
            blocked_reason(TitleBlocked::NotPermitted, TitleOperation::Save, &state),
            Msg::ReasonNoEditProject.en()
        );
        assert_eq!(
            blocked(&panel, TitleOperation::Take),
            Err(TitleBlocked::NotPreviewed)
        );
        assert_eq!(
            blocked(&panel, TitleOperation::OffAir),
            Err(TitleBlocked::OffAir)
        );
        assert!(
            panel
                .editor_mut()
                .set_input(input(TITLE), field(1), "Bea")
                .is_err()
        );

        // A graphics session edits, saves, previews, and takes.
        let state = ready_state(&model, true, true);
        let mut panel = synced(&state);
        let editor = panel.editor_mut();
        editor.set_input(input(TITLE), field(1), "Bea").unwrap();
        editor.set_input(input(TITLE), field(2), "x").unwrap();
        assert_eq!(
            blocked(&panel, TitleOperation::Save),
            Err(TitleBlocked::InvalidDraft)
        );
        panel
            .editor_mut()
            .set_input(input(TITLE), field(2), "12")
            .unwrap();
        assert_eq!(blocked(&panel, TitleOperation::Save), Ok(()));
        panel.editor_mut().preview(input(TITLE)).unwrap();
        assert_eq!(blocked(&panel, TitleOperation::Take), Ok(()));
        assert_eq!(
            blocked(&panel, TitleOperation::Update),
            Err(TitleBlocked::OffAir)
        );

        // A take by an air-only session with drafts names edit_project.
        let air_only = ready_state(&model, false, true);
        assert_eq!(
            blocked_reason(TitleBlocked::NotPermitted, TitleOperation::Take, &air_only),
            Msg::ReasonNoEditProject.en()
        );
        let edit_only = ready_state(&model, true, false);
        assert_eq!(
            blocked_reason(TitleBlocked::NotPermitted, TitleOperation::Take, &edit_only),
            Msg::ReasonNoTransition.en()
        );
        // Not ready names the connection gate.
        let connecting = StudioUiState::new(StudioConnectionStatus::Connecting);
        assert_eq!(
            blocked_reason(TitleBlocked::NotReady, TitleOperation::Save, &connecting),
            Msg::ReasonNotReady.en()
        );
    }

    #[test]
    fn title_workflow_gate_and_state_validate_workflow_intents() {
        let model = model(overlays(), overlays());
        let state = ready_state(&model, true, true);
        let title = input(TITLE);
        let row_value = |field: &str, value: &str| fm_protocol::TitleRowValue {
            field: field.to_owned(),
            value: value.to_owned(),
        };
        let accepted = resolve_title_intent(
            &state,
            TitleIntent::SetTitleRow {
                input: title,
                base_revision: 2,
                require: fm_protocol::TitleAirRequirement::OffAir,
                values: vec![row_value("Name", "Bea")],
                keep_live: false,
            },
        )
        .unwrap();
        assert_eq!(
            title_studio_intent(accepted),
            StudioIntent::SetTitleRow {
                input: title,
                base_revision: 2,
                require: fm_protocol::TitleAirRequirement::OffAir,
                values: vec![row_value("Name", "Bea")],
                keep_live: false,
            }
        );
        // Model row validation refuses duplicate fields before they reach the worker.
        assert_eq!(
            resolve_title_intent(
                &state,
                TitleIntent::SetTitleRow {
                    input: title,
                    base_revision: 2,
                    require: fm_protocol::TitleAirRequirement::OffAir,
                    values: vec![row_value("Name", "Ana"), row_value("Name", "Bea")],
                    keep_live: false,
                },
            ),
            Err(TitleRefusal::InvalidRow(
                fm_ui_model::TitleRowError::DuplicateField { index: 1 }
            ))
        );
        // Observed title revisions and template fields back the TitleState checks.
        assert_eq!(
            resolve_title_intent(
                &state,
                TitleIntent::SetTitleRow {
                    input: title,
                    base_revision: 99,
                    require: fm_protocol::TitleAirRequirement::OffAir,
                    values: vec![row_value("Name", "Bea")],
                    keep_live: false,
                },
            ),
            Err(TitleRefusal::StaleTitleRevision {
                expected: 2,
                provided: 99,
            })
        );
        assert_eq!(
            resolve_title_intent(
                &state,
                TitleIntent::SetTitleFieldExposure {
                    input: title,
                    field: field(99),
                    exposed: false,
                },
            ),
            Err(TitleRefusal::UnknownField(field(99)))
        );
        // Status reads need only a ready, synchronized view.
        let viewer = ready_state(&model, false, false);
        assert!(
            resolve_title_intent(
                &viewer,
                TitleIntent::RequestTitlePreviewState { input: title },
            )
            .is_ok()
        );
    }

    #[test]
    fn replies_and_abandons_resolve_the_pending_request() {
        let model = model(overlays(), overlays());
        let state = ready_state(&model, true, true);
        let mut panel = synced(&state);
        panel
            .editor_mut()
            .set_input(input(TITLE), field(1), "Bea")
            .unwrap();
        let command = panel
            .editor_mut()
            .request(input(TITLE), TitleOperation::Save)
            .unwrap();
        assert!(matches!(
            command.body,
            TitleCommandBody::Save {
                base_revision: 2,
                ..
            }
        ));
        assert_eq!(
            blocked(&panel, TitleOperation::Save),
            Err(TitleBlocked::Pending)
        );
        assert_eq!(
            TitleUpdate::Abandoned {
                request: command.request
            }
            .request(),
            command.request
        );
        panel.receive([TitleUpdate::Abandoned {
            request: command.request,
        }]);
        assert_eq!(blocked(&panel, TitleOperation::Save), Ok(()));
        // The draft survives the abandon.
        assert!(panel.editor().presentation(input(TITLE)).unwrap().dirty);

        let command = panel
            .editor_mut()
            .request(input(TITLE), TitleOperation::Save)
            .unwrap();
        let mut snapshot = TitleSnapshot::from_state(model.state().unwrap(), input(TITLE)).unwrap();
        snapshot.revision = 3;
        snapshot.fields[0].value = TitleFieldValue::Text("Bea".into());
        // An unrelated stale reply changes nothing; the real one applies.
        panel.receive([
            TitleUpdate::Abandoned { request: 999 },
            TitleUpdate::Reply(TitleReply::Applied {
                request: command.request,
                snapshot,
            }),
        ]);
        let presentation = panel.editor().presentation(input(TITLE)).unwrap();
        assert!(!presentation.pending && !presentation.dirty);
        assert_eq!(presentation.live_revision, 3);
    }

    #[test]
    fn air_badges_follow_desired_then_confirmed_routing() {
        let title = input(TITLE);
        let view = |desired, realized| model(desired, realized).view().unwrap();

        let on_air = view(keyed(TITLE, true, 255), keyed(TITLE, true, 255));
        assert_eq!(
            title_air_badge(Some(&on_air), title, true),
            TitleAirBadge::OnAir
        );
        assert_eq!(
            title_location(Some(&on_air), title),
            Some(TitleLocation::Overlay(2))
        );
        // Taken but not yet confirmed still reads on air: the take is desired.
        let taking = view(keyed(TITLE, true, 255), overlays());
        assert_eq!(
            title_air_badge(Some(&taking), title, true),
            TitleAirBadge::OnAir
        );
        // Off air requested while the channel still fades or still shows it.
        let fading = view(keyed(TITLE, false, 120), keyed(TITLE, true, 255));
        assert_eq!(
            title_air_badge(Some(&fading), title, true),
            TitleAirBadge::Clearing
        );
        let confirmed_only = view(overlays(), keyed(TITLE, true, 255));
        assert_eq!(
            title_air_badge(Some(&confirmed_only), title, false),
            TitleAirBadge::Clearing
        );
        let off = view(overlays(), overlays());
        assert_eq!(
            title_air_badge(Some(&off), title, false),
            TitleAirBadge::Off
        );
        assert_eq!(title_location(Some(&off), title), None);
        // Another source on the take channel is named so Take's replace is
        // no surprise.
        let busy = view(keyed(1, true, 255), keyed(1, true, 255));
        assert_eq!(view_channel_busy(Some(&busy), 2, title), Some(input(1)));
        assert_eq!(view_channel_busy(Some(&busy), 3, title), None);
        assert_eq!(view_channel_busy(Some(&on_air), 2, title), None);

        assert_eq!(TitleAirBadge::OnAir.tone(), Tone::OnAir);
        assert_eq!(TitleAirBadge::Clearing.tone(), Tone::Pending);
        assert_eq!(TitleAirBadge::Off.tone(), Tone::Idle);
        let words = |l: Locale| {
            [
                TitleAirBadge::OnAir,
                TitleAirBadge::Clearing,
                TitleAirBadge::Off,
            ]
            .map(|badge| l.text(badge.label()))
        };
        assert_eq!(words(Locale::ENGLISH), ["ON AIR", "CLEARING", "OFF AIR"]);
        assert_eq!(words(ES), ["AL AIRE", "SALIENDO", "FUERA DEL AIRE"]);
        assert_eq!(location_text(ES, TitleLocation::Overlay(2)), "en O2");
        assert_eq!(
            location_text(Locale::ENGLISH, TitleLocation::Program),
            "on Program"
        );
    }

    #[test]
    fn a_realized_manual_transition_still_showing_the_title_reads_clearing() {
        let title = input(TITLE);
        let mut view = model(overlays(), overlays()).view().unwrap();
        // The desired T-bar toward the title was cancelled, but the realized
        // mix still shows it.
        view.switcher.realized_manual_transition =
            fm_ui_model::ManualTransitionStatus::Active(fm_ui_model::ActiveManualTransition {
                kind: fm_protocol::ManualTransitionKind::Fade,
                from: input(1),
                to: title,
                interval_start: fm_protocol::ManualTransitionPosition::START,
                position: fm_protocol::ManualTransitionPosition::new(5_000).unwrap(),
            });
        assert_eq!(
            title_air_badge(Some(&view), title, false),
            TitleAirBadge::Clearing
        );
        assert_eq!(
            title_air_badge(Some(&view), input(2), false),
            TitleAirBadge::Off
        );
    }

    #[test]
    fn sync_follows_an_authority_restarted_at_a_lower_field_revision() {
        let model = model(overlays(), overlays());
        let state = ready_state(&model, true, true);
        let mut panel = synced(&state);
        // Before the restart this console saw the title at revision 5.
        let mut newer = TitleSnapshot::from_state(model.state().unwrap(), input(TITLE)).unwrap();
        newer.revision = 5;
        newer.fields[0].value = TitleFieldValue::Text("Lost".into());
        panel.editor_mut().observe(newer).unwrap();
        // The restarted daemon reports the saved revision 2 again.
        panel.sync(&state);
        let presentation = panel.editor().presentation(input(TITLE)).unwrap();
        assert_eq!(presentation.live_revision, 2);
        assert_eq!(presentation.base_revision, 2);
        assert_eq!(presentation.fields[0].input, "Ana");
        panel
            .editor_mut()
            .set_input(input(TITLE), field(1), "Bea")
            .unwrap();
        let command = panel
            .editor_mut()
            .request(input(TITLE), TitleOperation::Save)
            .unwrap();
        assert!(matches!(
            command.body,
            TitleCommandBody::Save {
                base_revision: 2,
                ..
            }
        ));
        // A stopped worker answers nothing: its pending titles unblock.
        let mut shell = StudioShell {
            titles: panel,
            ..StudioShell::default()
        };
        shell.abandon_title_requests();
        assert_eq!(blocked(&shell.titles, TitleOperation::Save), Ok(()));
    }

    #[test]
    fn content_over_the_title_bound_names_the_reason() {
        let state = StudioUiState::new(StudioConnectionStatus::Ready);
        let reason = blocked_reason(TitleBlocked::ContentTooLarge, TitleOperation::Save, &state);
        assert_eq!(reason, Msg::TitleRejTooLarge.en());
        assert_ne!(ES.tr(reason), reason);
    }

    #[test]
    fn labels_reasons_rejections_and_errors_are_localized() {
        let types = |l: Locale| {
            [
                FieldType::Text,
                FieldType::Number,
                FieldType::Color,
                FieldType::Image,
            ]
            .map(|field_type| l.text(field_type_label(field_type)))
        };
        assert_eq!(
            types(Locale::ENGLISH),
            ["TEXT", "NUMBER", "COLOUR", "IMAGE"]
        );
        assert_eq!(types(ES), ["TEXTO", "NÚMERO", "COLOR", "IMAGEN"]);
        let operations = |l: Locale| TitleOperation::ALL.map(|op| l.text(operation_label(op).0));
        assert_eq!(
            operations(Locale::ENGLISH),
            ["Save", "Take", "Update live", "Off air"]
        );
        assert_eq!(
            operations(ES),
            ["Guardar", "Tomar", "Actualizar en vivo", "Retirar del aire"]
        );
        assert_eq!(
            ES.format(
                operation_label(TitleOperation::Take).1,
                &[("channel", Arg::Plain(3))]
            ),
            "Llevar al aire el título previsualizado en O3"
        );

        let state = StudioUiState::new(StudioConnectionStatus::Ready);
        let reason = blocked_reason(TitleBlocked::Stale, TitleOperation::Take, &state);
        assert_eq!(
            reason,
            "the title changed on the server; rebase or discard your edits first"
        );
        assert_eq!(
            l10n::disabled_text(ES, ES.text(Msg::TitleOpTake), reason),
            "Tomar\nNo disponible: el título cambió en el servidor; rebase o descarte sus ediciones primero"
        );
        for blocked in [
            TitleBlocked::Pending,
            TitleBlocked::Stale,
            TitleBlocked::InvalidDraft,
            TitleBlocked::NotPreviewed,
            TitleBlocked::NoChanges,
            TitleBlocked::OnAir,
            TitleBlocked::OffAir,
        ] {
            let english = blocked_reason(blocked, TitleOperation::Save, &state);
            // Every reason is catalog text the console words in Spanish.
            assert_ne!(ES.tr(english), english, "{blocked:?}");
        }

        assert_eq!(
            rejected_text(Locale::ENGLISH, TitleRejection::OnProgram),
            "Refused: the title is on Program; switch Program away instead"
        );
        assert_eq!(
            rejected_text(ES, TitleRejection::Locked),
            "Rechazado: el proyecto o el título está bloqueado para edición"
        );
        assert_eq!(
            field_error_text(
                Locale::ENGLISH,
                FieldError::TextTooLong { max_chars: 1_024 }
            ),
            "Text is longer than 1,024 characters."
        );
        assert_eq!(
            field_error_text(ES, FieldError::InvalidColor),
            "Introduzca un color como #RRGGBB o #RRGGBBAA."
        );
        assert_eq!(
            field_error_text(
                ES,
                FieldError::TypeMismatch {
                    expected: FieldType::Number,
                    actual: FieldType::Text,
                }
            ),
            "Este campo admite número, no texto."
        );
    }

    #[test]
    fn empty_states_say_why_no_title_is_listed() {
        let disconnected = StudioUiState::new(StudioConnectionStatus::Disconnected);
        assert_eq!(
            titles_empty_text(&disconnected),
            (Msg::TitlesNone, Msg::TitlesNotSynced)
        );
        let model = model(overlays(), overlays());
        let state = ready_state(&model, true, true);
        assert_eq!(
            titles_empty_text(&state),
            (Msg::TitlesNone, Msg::TitlesWaiting)
        );
    }

    fn painted_text(output: &egui::FullOutput) -> Vec<String> {
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    fn draw(
        context: &egui::Context,
        shell: &mut StudioShell,
        state: &StudioUiState,
    ) -> Vec<String> {
        context.begin_pass(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1600.0, 1000.0),
            )),
            ..egui::RawInput::default()
        });
        let mut ui = Ui::new(
            context.clone(),
            egui::Id::new("fm-ui-egui-titles-test"),
            egui::UiBuilder::new()
                .layer_id(egui::LayerId::background())
                .max_rect(context.viewport_rect()),
        );
        let intents = StudioShell::without_thumbnail_subscription(shell.draw(&mut ui, state));
        assert!(intents.is_empty(), "{intents:?}");
        painted_text(&context.end_pass())
    }

    #[test]
    fn selecting_a_title_focuses_its_first_field_when_editable() {
        let model = model(keyed(TITLE, true, 255), keyed(TITLE, true, 255));
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        shell.layout.dock.show(crate::dock::PanelId::Titles);
        let viewer = ready_state(&model, false, true);
        draw(&context, &mut shell, &viewer);
        // A session that cannot edit keeps focus where it was.
        shell.titles.focus_field = true;
        draw(&context, &mut shell, &viewer);
        assert_eq!(context.memory(egui::Memory::focused), None);
        assert!(!shell.titles.focus_field);

        let editor = ready_state(&model, true, true);
        shell.titles.focus_field = true;
        draw(&context, &mut shell, &editor);
        draw(&context, &mut shell, &editor);
        assert_eq!(
            context.memory(egui::Memory::focused),
            Some(field_edit_id(input(TITLE), field(1)))
        );
    }

    #[test]
    fn the_titles_tab_draws_badges_conflicts_and_keys_in_both_languages() {
        let model = model(keyed(TITLE, true, 255), keyed(TITLE, true, 255));
        let state = ready_state(&model, true, true);
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        shell.layout.dock.show(crate::dock::PanelId::Titles);
        // The whole right column, so the editor's keys are in view.
        shell.layout.dock.close(crate::dock::PanelId::Outputs);
        shell.layout.dock.close(crate::dock::PanelId::Replay);
        let english = draw(&context, &mut shell, &state);
        for expected in [
            "TITLES",
            "Lower third",
            "ON AIR",
            "on O2",
            "Name",
            "COLOUR",
            "UPDATE LIVE",
            "OFF AIR",
            "REV 2",
        ] {
            assert!(
                english.iter().any(|text| text == expected),
                "missing {expected:?} in {english:?}"
            );
        }
        // A conflicting draft shows mine against theirs with Rebase.
        let editor = shell.titles.editor_mut();
        editor.set_input(input(TITLE), field(1), "Bea").unwrap();
        let mut theirs = TitleSnapshot::from_state(model.state().unwrap(), input(TITLE)).unwrap();
        theirs.revision = 3;
        theirs.fields[0].value = TitleFieldValue::Text("Cy".into());
        editor.observe(theirs).unwrap();
        shell.set_locale(ES);
        let mut unsynced = state.clone();
        unsynced.project_state = None;
        let spanish = draw(&context, &mut shell, &unsynced);
        for expected in [
            "TÍTULOS",
            "AL AIRE",
            "CONFLICTO",
            "MÍO",
            "SUYO",
            "Bea",
            "Cy",
            "REBASAR",
            "DESCARTAR TODO",
            "ACTUALIZAR EN VIVO",
            "TOMAR",
        ] {
            assert!(
                spanish.iter().any(|text| text == expected),
                "missing {expected:?} in {spanish:?}"
            );
        }
    }

    /// Draws the Titles tab alone into a 900x1200 pass at egui time `time`
    /// and returns the painted text and the intents it asked for.
    fn draw_panel(
        context: &egui::Context,
        panel: &mut TitlesPanel,
        state: &StudioUiState,
        time: f64,
    ) -> (Vec<String>, Vec<StudioIntent>) {
        context.begin_pass(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(900.0, 1200.0),
            )),
            time: Some(time),
            ..egui::RawInput::default()
        });
        let mut ui = Ui::new(
            context.clone(),
            egui::Id::new("fm-ui-egui-titles-panel-test"),
            egui::UiBuilder::new()
                .layer_id(egui::LayerId::background())
                .max_rect(context.viewport_rect()),
        );
        let mut intents = Vec::new();
        panel.sync(state);
        panel.draw(&mut ui, state, &mut intents);
        (painted_text(&context.end_pass()), intents)
    }

    /// GX-006: each field shows its browser exposure, and the selected
    /// title's In / Hold / Out strip follows `title_phases`, its shown time
    /// running on from the record at the show's frame rate.
    #[test]
    fn fields_show_web_exposure_and_the_strip_follows_title_phases() {
        let mut model = model(keyed(TITLE, true, 255), keyed(TITLE, true, 255));
        let clip = fm_protocol::WireTitleClip::from_tracks(
            fm_animation::Timebase::new(fm_types::FrameRate::new(30, 1).unwrap()),
            15,
            9,
            Vec::new(),
        )
        .unwrap();
        model
            .apply_title_animation_state(fm_protocol::TitleAnimationStateMessage {
                revision: 10,
                input: WireInputId::from_domain(input(TITLE)),
                animation_revision: 1,
                clip: Box::new(clip),
            })
            .unwrap();
        let mut state = ready_state(&model, true, true);
        let context = egui::Context::default();
        let mut panel = TitlesPanel::default();
        let (idle, intents) = draw_panel(&context, &mut panel, &state, 1.0);
        assert!(intents.is_empty(), "{intents:?}");
        for expected in ["Web", "IN", "HOLD", "OUT", "Not shown"] {
            assert!(
                idle.iter().any(|text| text == expected),
                "{expected:?} in {idle:?}"
            );
        }
        assert_eq!(idle.iter().filter(|text| *text == "Web").count(), 4);

        // Taken 30 frames ago on air; one second later it reads 2.0 s.
        state.title_phases = Some(fm_protocol::TitlePhasesMessage {
            frame: 130,
            titles: vec![fm_protocol::TitlePhaseStatus {
                input: WireInputId::from_domain(input(TITLE)),
                phase: fm_protocol::TitlePhase::Hold,
                phase_frame: 0,
                phase_frames: 0,
                timeline: Some(fm_protocol::TitleTimelineStatus {
                    shown: fm_protocol::TitleShownOn::Air,
                    since_frame: 100,
                }),
            }],
        });
        let (taken, _) = draw_panel(&context, &mut panel, &state, 2.0);
        assert!(taken.iter().any(|text| text == "On air 1.0 s"), "{taken:?}");
        let (later, _) = draw_panel(&context, &mut panel, &state, 3.0);
        assert!(later.iter().any(|text| text == "On air 2.0 s"), "{later:?}");
    }

    /// GX-005, Protocol 2.181: a title's daemon preview state draws its
    /// policy, live values, and staged changes, and Commit/Discard keys.
    #[test]
    fn title_preview_state_draws_live_values_and_staged_changes() {
        let model = model(overlays(), overlays());
        let mut state = ready_state(&model, true, false);
        state.title_preview_states.insert(
            input(TITLE),
            fm_protocol::TitlePreviewStateResponse {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: "state-1".into(),
                input: WireInputId::from_domain(input(TITLE)),
                policy: fm_protocol::TitlePreviewPolicy::KeepLiveOnError,
                preview_revision: 2,
                title_field_revision: 2,
                on_air: false,
                live: vec![
                    fm_protocol::TitlePreviewValue {
                        field: "Name".into(),
                        value: fm_protocol::TitlePreviewBoundValue::Text("Harbor".into()),
                    },
                    fm_protocol::TitlePreviewValue {
                        field: "Score".into(),
                        value: fm_protocol::TitlePreviewBoundValue::Number(4),
                    },
                ],
                staged: Some(fm_protocol::TitlePreviewStaged {
                    base_revision: 2,
                    changes: vec![
                        fm_protocol::TitlePreviewChange::Changed {
                            field: "Name".into(),
                            previous: fm_protocol::TitlePreviewBoundValue::Text("Harbor".into()),
                            value: fm_protocol::TitlePreviewBoundValue::Text("New".into()),
                        },
                        fm_protocol::TitlePreviewChange::Removed {
                            field: "Score".into(),
                            previous: fm_protocol::TitlePreviewBoundValue::Number(4),
                        },
                    ],
                }),
            },
        );
        let context = egui::Context::default();
        let mut panel = TitlesPanel::default();
        let (texts, intents) = draw_panel(&context, &mut panel, &state, 1.0);
        assert!(intents.is_empty(), "{intents:?}");
        for expected in [
            "Preview r2 · fields r2 · keep failed · staged",
            "Live: Name=\"Harbor\", Score=4",
            "~ Name: \"Harbor\" -> \"New\"",
            "− Score = 4",
            "Commit preview",
            "Discard preview",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected:?} in {texts:?}"
            );
        }
    }

    /// GX-005, Protocol 2.183: the titles panel shows the daemon's row
    /// cursor, its selected row, wrap mode, and stage/apply controls.
    #[test]
    fn title_cursor_state_draws_selected_row_and_controls() {
        assert_eq!(
            parse_title_row_cursor_draft("Name=Ada\nScore=1\n\nName=Bo\nScore=2").unwrap(),
            vec![
                vec![
                    fm_protocol::TitleRowValue {
                        field: "Name".into(),
                        value: "Ada".into(),
                    },
                    fm_protocol::TitleRowValue {
                        field: "Score".into(),
                        value: "1".into(),
                    },
                ],
                vec![
                    fm_protocol::TitleRowValue {
                        field: "Name".into(),
                        value: "Bo".into(),
                    },
                    fm_protocol::TitleRowValue {
                        field: "Score".into(),
                        value: "2".into(),
                    },
                ],
            ]
        );
        assert!(parse_title_row_cursor_draft("  \n").is_err());
        assert!(parse_title_row_cursor_draft("broken").is_err());

        let model = model(overlays(), overlays());
        let mut state = ready_state(&model, true, false);
        state.title_row_cursors.insert(
            input(TITLE),
            fm_protocol::TitleRowCursorResponse {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: "cursor-1".into(),
                input: WireInputId::from_domain(input(TITLE)),
                loaded: true,
                edge: fm_protocol::TitleRowCursorEdge::Wrap,
                rows: 3,
                selected: Some(1),
                row: vec![
                    fm_protocol::TitleRowValue {
                        field: "Name".into(),
                        value: "Bo".into(),
                    },
                    fm_protocol::TitleRowValue {
                        field: "Score".into(),
                        value: "2".into(),
                    },
                ],
                error: None,
            },
        );
        let context = egui::Context::default();
        let mut panel = TitlesPanel::default();
        let (texts, intents) = draw_panel(&context, &mut panel, &state, 1.0);
        assert!(intents.is_empty(), "{intents:?}");
        for expected in [
            "Data-row cursor",
            "Load rows",
            "Wrap at ends",
            "First",
            "Previous row",
            "Next row",
            "Last",
            "Row 2 of 3 · wrap · Name=Bo, Score=2",
            "Stage selected row",
            "Apply selected row",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected:?} in {texts:?}"
            );
        }
    }

    /// GX-003, Protocol 2.176: the titles panel shows and operates a title's
    /// scoreboard state.
    #[test]
    fn title_scoreboard_state_draws_scores_clocks_and_controls() {
        let model = model(overlays(), overlays());
        let mut state = ready_state(&model, true, false);
        state.scoreboard_states.insert(
            input(TITLE),
            fm_protocol::ScoreboardStateResponse {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: "score-1".into(),
                input: WireInputId::from_domain(input(TITLE)),
                frame: 30,
                state: Some(fm_protocol::ScoreboardState {
                    revision: 2,
                    home: fm_protocol::ScoreboardTeamStatus {
                        name: "Harbor City".into(),
                        abbreviation: "HAR".into(),
                        score: 3,
                        player: None,
                        roster: vec!["23 Jane Doe".into()],
                    },
                    away: fm_protocol::ScoreboardTeamStatus {
                        name: "Valley United".into(),
                        abbreviation: "VAL".into(),
                        score: 12,
                        player: None,
                        roster: Vec::new(),
                    },
                    period: 2,
                    clock: fm_protocol::ScoreboardClockStatus {
                        value_ms: 89_000,
                        display: "01:29".into(),
                        running: true,
                        format: fm_protocol::ScoreboardClockFormat::MinutesSeconds,
                    },
                    shot_clock: Some(fm_protocol::ScoreboardClockStatus {
                        value_ms: 14_000,
                        display: "14".into(),
                        running: false,
                        format: fm_protocol::ScoreboardClockFormat::MinutesSeconds,
                    }),
                }),
            },
        );
        let context = egui::Context::default();
        let mut panel = TitlesPanel::default();
        let (texts, intents) = draw_panel(&context, &mut panel, &state, 1.0);
        assert!(intents.is_empty(), "{intents:?}");
        for expected in [
            "Scoreboard",
            "Harbor City 3 — Valley United 12 · Period 2",
            "Clock 01:29 · in progress",
            "Shot 14 · stopped",
            "Start shot",
            "Reset scores",
            "23 Jane Doe",
            "Feature roster player",
            "Remove roster player",
            "Add roster player",
            "Set shot duration",
            "Set scoreboard formats",
            "Select roster by number",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected:?} in {texts:?}"
            );
        }
    }

    const FULL_CRAWL_DOCUMENT: &str = "freemix-crawl 1\nmode crawl\nbounds 10 8 300 40\nspeed 120 1\nframe_rate 30 1\nstart_frame 0\nseparator x7c\ngap 5\nfont x637261776c2d66616365 20\nfill #ffffffff\nbackground none\nopacity 255\nalignment start center\nitems 2\nitem x4669727374 none none 0\nitem x5365636f6e64 #ff0000ff none 0\n";

    /// GX-003, Protocol 2.181: the titles panel shows and applies crawl item
    /// texts and structured configuration fields.
    #[test]
    fn title_crawl_state_draws_items_and_apply_control() {
        let model = model(overlays(), overlays());
        let mut state = ready_state(&model, true, false);
        state.crawl_states.insert(
            input(TITLE),
            fm_protocol::CrawlStateResponse {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: "crawl-1".into(),
                input: WireInputId::from_domain(input(TITLE)),
                frame: 30,
                distance_px: 72,
                document: Some(FULL_CRAWL_DOCUMENT.into()),
                texts: vec!["First".into(), "Second".into()],
            },
        );
        let context = egui::Context::default();
        let mut panel = TitlesPanel::default();
        let (texts, intents) = draw_panel(&context, &mut panel, &state, 1.0);
        assert!(intents.is_empty(), "{intents:?}");
        for expected in [
            "Crawl ticker",
            "Apply crawl texts",
            "Apply crawl document",
            "Crawl configuration",
            "Apply crawl config",
            "Start frame",
            "Separator",
            "Horizontal alignment",
            "Vertical alignment",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected:?} in {texts:?}"
            );
        }
        assert_eq!(panel.crawl_draft, "First\nSecond");
        assert_eq!(panel.crawl_document_draft, FULL_CRAWL_DOCUMENT);
        let config = panel
            .crawl_config
            .as_ref()
            .expect("structured config parses");
        assert_eq!(config.to_document().as_deref(), Some(FULL_CRAWL_DOCUMENT));
    }

    #[test]
    fn crawl_config_draft_edits_configuration_and_preserves_items() {
        let mut config = CrawlConfigDraft::parse(FULL_CRAWL_DOCUMENT).unwrap();
        config.mode = CrawlModeDraft::Roll;
        config.start_frame = 42;
        config.separator = "Queued".into();
        config.font_family = "Sans".into();
        config.font_size_px = 32;
        config.horizontal = CrawlAlignmentDraft::Center;
        config.background = "#112233ff".into();
        let document = config.to_document().unwrap();
        assert!(document.contains("mode roll\n"), "{document}");
        assert!(document.contains("start_frame 42\n"), "{document}");
        assert!(document.contains("separator x517565756564\n"), "{document}");
        assert!(document.contains("font x53616e73 32\n"), "{document}");
        assert!(document.contains("background #112233ff\n"), "{document}");
        assert!(document.contains("alignment center center\n"), "{document}");
        assert!(
            document.ends_with(
                "items 2\nitem x4669727374 none none 0\nitem x5365636f6e64 #ff0000ff none 0\n"
            ),
            "{document}"
        );
        assert_eq!(
            CrawlConfigDraft::parse(&document)
                .unwrap()
                .to_document()
                .as_deref(),
            Some(document.as_str())
        );
        assert!(CrawlConfigDraft::parse("freemix-crawl 1\n").is_none());
        config.fill = "blue".into();
        assert!(config.to_document().is_none());
    }

    /// Protocol 2.59: the shell turns the input thumbnail feed on once the    /// Protocol 2.59: the shell turns the input thumbnail feed on once the
    /// input bank is drawn on a ready session, sends nothing while that
    /// holds, and turns it off when the session is lost. (This module's
    /// ready-session fixture is reused; the behaviour lives in the shell.)
    #[test]
    fn the_input_bank_subscribes_to_thumbnails_only_while_drawn_and_ready() {
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        let model = model(overlays(), overlays());
        let ready = ready_state(&model, false, false);
        let frame = |shell: &mut StudioShell, state: &StudioUiState| {
            context.begin_pass(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1600.0, 1000.0),
                )),
                ..egui::RawInput::default()
            });
            let mut ui = Ui::new(
                context.clone(),
                egui::Id::new("fm-ui-egui-thumbnail-subscription-test"),
                egui::UiBuilder::new()
                    .layer_id(egui::LayerId::background())
                    .max_rect(context.viewport_rect()),
            );
            let intents = shell.draw(&mut ui, state);
            let _ = context.end_pass();
            intents
                .into_iter()
                .filter(|intent| matches!(intent, StudioIntent::InputThumbnails { .. }))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            frame(&mut shell, &ready),
            vec![StudioIntent::InputThumbnails { enabled: true }]
        );
        assert_eq!(frame(&mut shell, &ready), Vec::new());
        let lost = StudioUiState::new(StudioConnectionStatus::Backoff);
        assert_eq!(
            frame(&mut shell, &lost),
            vec![StudioIntent::InputThumbnails { enabled: false }]
        );
        assert_eq!(frame(&mut shell, &lost), Vec::new());
    }
}
