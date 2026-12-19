//! Studio's live scope monitor window (SW-010).
//!
//! The window edits the persisted monitoring session (point, selected
//! scopes, split orientation/share, and cadence) and draws the daemon's
//! latest lossy `scope_report` telemetry. Applying sends one
//! `SetScopeMonitor` project edit; the replicated `scope_monitor` field and
//! changed event synchronize the draft.

use egui::{
    Align2, Button, Color32, ComboBox, CornerRadius, DragValue, Grid, Painter, Pos2, Rect,
    RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2,
};
use fm_protocol::{
    MonitorFrameOrigin, SCOPE_REPORT_BINS, ScopeReportMessage, WireScopeMonitorSettings,
};
use fm_types::{
    MAX_SCOPE_CADENCE_FRAMES, MIN_SCOPE_CADENCE_FRAMES, SCOPE_SPLIT_FULL_BASIS_POINTS,
    ScopeMonitorPoint, ScopeMonitorSplit, ScopeSplitOrientation,
};
use fm_ui_model::i18n::{Arg, Locale};

use crate::dock::ToolWindow;
use crate::gating::{Capability, Hint, unavailable_reason};
use crate::theme::{border_color, muted_color};
use crate::{ControlPermission, StudioIntent, StudioShell, StudioUiState, workspace};

const DEFAULT_SPLIT_VIDEO_BASIS_POINTS: u16 = 6_000;

/// Local draft and window state of the live scope monitor tool window.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ScopesWindow {
    pub(crate) open: bool,
    draft: WireScopeMonitorSettings,
    /// The server session the draft was last reconciled with.
    loaded: Option<WireScopeMonitorSettings>,
}

impl ScopesWindow {
    /// Reconciles the draft with the replicated session, following server
    /// changes while the operator has no unsaved edits (including undo/redo).
    pub(crate) fn sync_settings(&mut self, current: WireScopeMonitorSettings) {
        if self.loaded != Some(current) {
            if self.loaded.is_none() || self.draft == self.loaded.unwrap_or_default() {
                self.draft = current;
            }
            self.loaded = Some(current);
        }
    }

    fn sync(&mut self, state: &StudioUiState) {
        if let Some(view) = &state.view {
            self.sync_settings(view.scope_monitor);
        }
    }
}

impl StudioShell {
    /// Opens the live scope monitor window.
    pub fn open_scopes(&mut self) {
        self.scopes.open = true;
    }

    /// Whether the live scope monitor window is open.
    #[must_use]
    pub const fn scopes_open(&self) -> bool {
        self.scopes.open
    }

    /// Draws the live scope monitor window when open, inline or in its
    /// popped-out native window.
    pub(crate) fn draw_scopes_window(
        &mut self,
        context: &egui::Context,
        state: &StudioUiState,
        intents: &mut Vec<StudioIntent>,
    ) {
        if !self.scopes.open {
            return;
        }
        self.scopes.sync(state);
        let l = self.locale;
        let close_hover = l.text(fm_ui_model::i18n::Msg::ScopesClose);
        let mut open = true;
        if let Some(geometry) = self.layout.tool_popped(ToolWindow::Scopes) {
            let (id, builder) = self.tool_viewport(ToolWindow::Scopes, geometry);
            let (outcome, close) = context.show_viewport_immediate(id, builder, |ui, class| {
                let shown = workspace::tool_popout_frame(
                    ui,
                    l,
                    ToolWindow::Scopes,
                    class,
                    close_hover,
                    |ui| {
                        ScrollArea::vertical()
                            .id_salt("studio-scopes-scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                self.draw_scopes_contents(ui, state, intents);
                            });
                    },
                );
                let native = class != egui::ViewportClass::EmbeddedWindow;
                self.tool_window_keys(ui, state, ToolWindow::Scopes, (native, None), intents);
                shown
            });
            open = !close;
            self.finish_tool_popout(ToolWindow::Scopes, outcome);
        } else {
            let area = workspace::tool_area(self, context);
            let max_height = (area.height() - workspace::TOOL_HEADER_HEIGHT - 48.0).max(200.0);
            let shown = egui::Window::new(l.text(fm_ui_model::i18n::Msg::GradeScopes))
                .id(egui::Id::new("studio-scopes-window"))
                .title_bar(false)
                .auto_sized()
                .collapsible(false)
                .constrain_to(area)
                .pivot(Align2::RIGHT_BOTTOM)
                .default_pos(pos2(area.right() - 4.0, area.bottom() - 4.0))
                .frame(workspace::tool_window_frame())
                .show(context, |ui| {
                    let header = workspace::floating_tool_frame(
                        ui,
                        l,
                        ToolWindow::Scopes,
                        close_hover,
                        |ui| {
                            ScrollArea::vertical()
                                .id_salt("studio-scopes-scroll")
                                .max_height(max_height)
                                .show(ui, |ui| {
                                    self.draw_scopes_contents(ui, state, intents);
                                });
                        },
                    )
                    .0;
                    self.tool_window_keys(ui, state, ToolWindow::Scopes, (false, None), intents);
                    header
                });
            if let Some(header) = shown.and_then(|shown| shown.inner) {
                open = !header.close;
                if header.pop_out {
                    self.layout.set_tool_popped(ToolWindow::Scopes, true);
                }
            }
        }
        if !open {
            self.scopes.open = false;
        }
    }

    #[allow(clippy::too_many_lines)] // the whole session editor and report view
    fn draw_scopes_contents(
        &mut self,
        ui: &mut Ui,
        state: &StudioUiState,
        intents: &mut Vec<StudioIntent>,
    ) {
        let l = self.locale;
        ui.set_min_width(380.0);
        let Some(view) = &state.view else {
            ui.label(l.text(fm_ui_model::i18n::Msg::ScopesUnavailable));
            return;
        };
        let server = view.scope_monitor;
        let edit_allowed = state
            .control_gate()
            .control_refusal(ControlPermission::EditProject)
            .is_none();
        let mut draft = self.scopes.draft;

        ui.add_enabled_ui(edit_allowed, |ui| {
            ui.horizontal(|ui| {
                ui.label(l.text(fm_ui_model::i18n::Msg::ScopesPoint))
                    .on_hover_text(l.text(fm_ui_model::i18n::Msg::ScopesPointHover));
                let mut point = draft.point;
                ComboBox::from_id_salt("studio-scopes-point")
                    .selected_text(point_label(l, point, view))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut point,
                            ScopeMonitorPoint::Program,
                            l.text(fm_ui_model::i18n::Msg::PanelProgram),
                        );
                        ui.selectable_value(
                            &mut point,
                            ScopeMonitorPoint::Preview,
                            l.text(fm_ui_model::i18n::Msg::PanelPreview),
                        );
                        for (index, (input, name)) in
                            view.inputs.iter().zip(&view.input_names).enumerate()
                        {
                            let number = u64::try_from(index + 1).unwrap_or(u64::MAX);
                            let label = l.format(
                                fm_ui_model::i18n::Msg::ScopesInputChoice,
                                &[
                                    ("number", Arg::Plain(number)),
                                    ("name", Arg::Str(name.as_str())),
                                ],
                            );
                            ui.selectable_value(
                                &mut point,
                                ScopeMonitorPoint::Input(*input),
                                label,
                            );
                        }
                    });
                draft.point = point;
            });

            ui.horizontal_wrapped(|ui| {
                ui.label(l.text(fm_ui_model::i18n::Msg::ScopesSelection))
                    .on_hover_text(l.text(fm_ui_model::i18n::Msg::ScopesSelectionHover));
                for (index, (label, hover)) in [
                    (
                        fm_ui_model::i18n::Msg::GradeScopeWaveform,
                        fm_ui_model::i18n::Msg::GradeScopeWaveformHover,
                    ),
                    (
                        fm_ui_model::i18n::Msg::GradeScopeParade,
                        fm_ui_model::i18n::Msg::GradeScopeParadeHover,
                    ),
                    (
                        fm_ui_model::i18n::Msg::GradeScopeVectorscope,
                        fm_ui_model::i18n::Msg::GradeScopeVectorscopeHover,
                    ),
                    (
                        fm_ui_model::i18n::Msg::GradeScopeHistogram,
                        fm_ui_model::i18n::Msg::GradeScopeHistogramHover,
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    ui.checkbox(&mut draft.scopes[index], l.text(label))
                        .on_hover_text(l.text(hover));
                }
            });

            ui.horizontal(|ui| {
                ui.label(l.text(fm_ui_model::i18n::Msg::ScopesSplit))
                    .on_hover_text(l.text(fm_ui_model::i18n::Msg::ScopesSplitHover));
                let mut mode = match draft.split {
                    None => 0_u8,
                    Some(split) => match split.orientation {
                        ScopeSplitOrientation::Horizontal => 1,
                        ScopeSplitOrientation::Vertical => 2,
                    },
                };
                let before = mode;
                ComboBox::from_id_salt("studio-scopes-split")
                    .selected_text(match mode {
                        0 => l.text(fm_ui_model::i18n::Msg::ScopesSplitOff),
                        1 => l.text(fm_ui_model::i18n::Msg::ScopesSplitHorizontal),
                        _ => l.text(fm_ui_model::i18n::Msg::ScopesSplitVertical),
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut mode,
                            0,
                            l.text(fm_ui_model::i18n::Msg::ScopesSplitOff),
                        );
                        ui.selectable_value(
                            &mut mode,
                            1,
                            l.text(fm_ui_model::i18n::Msg::ScopesSplitHorizontal),
                        );
                        ui.selectable_value(
                            &mut mode,
                            2,
                            l.text(fm_ui_model::i18n::Msg::ScopesSplitVertical),
                        );
                    });
                if mode != before {
                    draft.split = match mode {
                        0 => None,
                        1 => Some(ScopeMonitorSplit {
                            orientation: ScopeSplitOrientation::Horizontal,
                            video_basis_points: draft
                                .split
                                .map_or(DEFAULT_SPLIT_VIDEO_BASIS_POINTS, |split| {
                                    split.video_basis_points
                                }),
                            scope_basis_points: draft.split.map_or(
                                SCOPE_SPLIT_FULL_BASIS_POINTS - DEFAULT_SPLIT_VIDEO_BASIS_POINTS,
                                |split| split.scope_basis_points,
                            ),
                        }),
                        _ => Some(ScopeMonitorSplit {
                            orientation: ScopeSplitOrientation::Vertical,
                            video_basis_points: draft
                                .split
                                .map_or(DEFAULT_SPLIT_VIDEO_BASIS_POINTS, |split| {
                                    split.video_basis_points
                                }),
                            scope_basis_points: draft.split.map_or(
                                SCOPE_SPLIT_FULL_BASIS_POINTS - DEFAULT_SPLIT_VIDEO_BASIS_POINTS,
                                |split| split.scope_basis_points,
                            ),
                        }),
                    };
                }
                if let Some(split) = draft.split.as_mut() {
                    ui.label(l.text(fm_ui_model::i18n::Msg::ScopesVideoShare))
                        .on_hover_text(l.text(fm_ui_model::i18n::Msg::ScopesVideoShareHover));
                    let mut video = split.video_basis_points;
                    if ui
                        .add(
                            DragValue::new(&mut video)
                                .range(1..=SCOPE_SPLIT_FULL_BASIS_POINTS - 1)
                                .speed(50),
                        )
                        .changed()
                    {
                        split.video_basis_points = video;
                        split.scope_basis_points = SCOPE_SPLIT_FULL_BASIS_POINTS - video;
                    }
                    let summary = l.format(
                        fm_ui_model::i18n::Msg::ScopesSplitSummary,
                        &[
                            ("video", Arg::Plain(u64::from(split.video_basis_points))),
                            ("scope", Arg::Plain(u64::from(split.scope_basis_points))),
                        ],
                    );
                    ui.label(RichText::new(summary).small().color(muted_color()));
                }
            });

            ui.horizontal(|ui| {
                ui.label(l.text(fm_ui_model::i18n::Msg::ScopesCadence))
                    .on_hover_text(l.text(fm_ui_model::i18n::Msg::ScopesCadenceHover));
                ui.add(
                    DragValue::new(&mut draft.cadence_frames)
                        .range(MIN_SCOPE_CADENCE_FRAMES..=MAX_SCOPE_CADENCE_FRAMES),
                );
            });
        });

        let dirty = draft != server;
        let apply_reason = if edit_allowed {
            if dirty {
                ""
            } else {
                fm_ui_model::i18n::Msg::ScopesReasonSaved.en()
            }
        } else {
            unavailable_reason(state, Capability::EditProject)
        };
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    edit_allowed && dirty,
                    Button::new(l.text(fm_ui_model::i18n::Msg::ScopesApply)),
                )
                .hint(
                    l.text(fm_ui_model::i18n::Msg::ScopesApplyHover),
                    apply_reason,
                )
                .clicked()
            {
                intents.push(StudioIntent::SetScopeMonitor { settings: draft });
            }
            if ui
                .add_enabled(
                    edit_allowed && dirty,
                    Button::new(l.text(fm_ui_model::i18n::Msg::ScopesReset)),
                )
                .on_hover_text(l.text(fm_ui_model::i18n::Msg::ScopesResetHover))
                .clicked()
            {
                draft = server;
            }
        });
        self.scopes.draft = draft;

        ui.separator();
        if let Some(report) = &state.scope_report {
            let point = point_label(l, report.settings.point, view);
            let origin = l.text(match report.origin {
                MonitorFrameOrigin::Simulated => fm_ui_model::i18n::Msg::ScopesOriginSimulated,
                MonitorFrameOrigin::Native => fm_ui_model::i18n::Msg::ScopesOriginNative,
            });
            let meta = l.format(
                fm_ui_model::i18n::Msg::ScopesReportMeta,
                &[
                    ("point", Arg::Str(point.as_str())),
                    ("frame", Arg::Plain(report.frame)),
                    ("origin", Arg::Str(origin)),
                    ("sequence", Arg::Plain(report.sequence)),
                ],
            );
            ui.label(RichText::new(meta).small().color(muted_color()))
                .on_hover_text(l.text(fm_ui_model::i18n::Msg::ScopesReportMetaHover));
            let selected: Vec<usize> = (0..4)
                .filter(|kind| report.settings.scopes[*kind])
                .collect();
            if selected.is_empty() {
                ui.label(l.text(fm_ui_model::i18n::Msg::ScopesNoSelection));
            } else {
                ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                Grid::new("studio-scopes-panels")
                    .num_columns(2)
                    .spacing([8.0, 10.0])
                    .show(ui, |ui| {
                        for (slot, kind) in selected.iter().enumerate() {
                            draw_scope_cell(ui, l, report, *kind);
                            if slot % 2 == 1 {
                                ui.end_row();
                            }
                        }
                        if selected.len() % 2 == 1 {
                            ui.end_row();
                        }
                    });
            }
        } else {
            ui.label(l.text(fm_ui_model::i18n::Msg::ScopesWaiting));
        }
    }
}

fn point_label(locale: Locale, point: ScopeMonitorPoint, view: &fm_ui_model::ClientView) -> String {
    match point {
        ScopeMonitorPoint::Program => locale.text(fm_ui_model::i18n::Msg::PanelProgram).to_owned(),
        ScopeMonitorPoint::Preview => locale.text(fm_ui_model::i18n::Msg::PanelPreview).to_owned(),
        ScopeMonitorPoint::Input(input) => {
            if let Some(index) = view.inputs.iter().position(|candidate| *candidate == input) {
                let number = u64::try_from(index + 1).unwrap_or(u64::MAX);
                locale.format(
                    fm_ui_model::i18n::Msg::ScopesInputChoice,
                    &[
                        ("number", Arg::Plain(number)),
                        (
                            "name",
                            Arg::Str(view.input_names.get(index).map_or("?", String::as_str)),
                        ),
                    ],
                )
            } else {
                format!("input:{input}")
            }
        }
    }
}

fn scope_title(kind: usize) -> (fm_ui_model::i18n::Msg, fm_ui_model::i18n::Msg) {
    match kind {
        0 => (
            fm_ui_model::i18n::Msg::GradeScopeWaveform,
            fm_ui_model::i18n::Msg::GradeScopeWaveformHover,
        ),
        1 => (
            fm_ui_model::i18n::Msg::GradeScopeParade,
            fm_ui_model::i18n::Msg::GradeScopeParadeHover,
        ),
        2 => (
            fm_ui_model::i18n::Msg::GradeScopeVectorscope,
            fm_ui_model::i18n::Msg::GradeScopeVectorscopeHover,
        ),
        _ => (
            fm_ui_model::i18n::Msg::GradeScopeHistogram,
            fm_ui_model::i18n::Msg::GradeScopeHistogramHover,
        ),
    }
}

fn draw_scope_cell(ui: &mut Ui, l: Locale, report: &ScopeReportMessage, kind: usize) {
    let (title, hover) = scope_title(kind);
    ui.vertical(|ui| {
        ui.label(RichText::new(l.text(title)).small().color(muted_color()))
            .on_hover_text(l.text(hover));
        let width = ui.available_width().clamp(120.0, 210.0);
        let height = (width * 0.72).max(90.0);
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(10, 10, 14));
        match kind {
            0 => {
                if let Some(cells) = report.waveform.as_deref() {
                    paint_trace(&painter, rect, cells, 64, 64, [190, 255, 200], true);
                }
            }
            1 => {
                if let Some(cells) = report.parade.as_deref() {
                    paint_parade(&painter, rect, cells);
                }
            }
            2 => {
                let stroke = Stroke::new(1.0, Color32::from_gray(64));
                painter.circle_stroke(rect.center(), rect.height() / 2.0 - 1.0, stroke);
                painter.line_segment(
                    [
                        pos2(rect.center().x, rect.top()),
                        pos2(rect.center().x, rect.bottom()),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        pos2(rect.left(), rect.center().y),
                        pos2(rect.right(), rect.center().y),
                    ],
                    stroke,
                );
                if let Some(cells) = report.vectorscope.as_deref() {
                    paint_trace(&painter, rect, cells, 64, 64, [225, 255, 215], false);
                }
            }
            _ => {
                if let Some(cells) = report.histogram.as_deref() {
                    paint_histogram(&painter, rect, cells);
                }
            }
        }
        painter.rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(1.0, border_color()),
            StrokeKind::Inside,
        );
        let _ = response;
    });
}

fn paint_trace(
    painter: &Painter,
    rect: Rect,
    cells: &[u16],
    width_bins: usize,
    height_bins: usize,
    color: [u8; 3],
    flip_y: bool,
) {
    let Some(peak) = cells.iter().copied().max().filter(|peak| *peak > 0) else {
        return;
    };
    #[allow(clippy::cast_precision_loss)]
    let peak = f32::from(peak);
    #[allow(clippy::cast_precision_loss)]
    let (cell_width, cell_height) = (
        rect.width() / width_bins as f32,
        rect.height() / height_bins as f32,
    );
    for (index, &count) in cells.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let x = index % width_bins;
        let row = index / width_bins;
        let y = if flip_y { height_bins - 1 - row } else { row };
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let intensity = ((f32::from(count) / peak).powf(0.45) * 255.0).clamp(32.0, 255.0) as u8;
        let color = Color32::from_rgba_unmultiplied(color[0], color[1], color[2], intensity);
        #[allow(clippy::cast_precision_loss)]
        let min = pos2(
            rect.left() + x as f32 * cell_width,
            rect.top() + y as f32 * cell_height,
        );
        let cell = Rect::from_min_size(min, vec2(cell_width.max(1.0), cell_height.max(1.0)));
        painter.rect_filled(cell, CornerRadius::ZERO, color);
    }
}

fn paint_parade(painter: &Painter, rect: Rect, cells: &[u16]) {
    let plane = 64 * 64;
    if cells.len() < plane * 3 {
        return;
    }
    let gap = 4.0;
    let width = ((rect.width() - gap * 2.0) / 3.0).max(1.0);
    for (index, color) in [[255, 90, 90], [90, 235, 110], [110, 150, 255]]
        .into_iter()
        .enumerate()
    {
        #[allow(clippy::cast_precision_loss)]
        let left = rect.left() + index as f32 * (width + gap);
        let plane_rect = Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height()));
        paint_trace(
            painter,
            plane_rect,
            &cells[index * plane..(index + 1) * plane],
            64,
            64,
            color,
            true,
        );
    }
}

fn paint_histogram(painter: &Painter, rect: Rect, cells: &[u16]) {
    let bins = SCOPE_REPORT_BINS;
    if cells.len() < bins * 4 {
        return;
    }
    let Some(peak) = cells.iter().copied().max().filter(|peak| *peak > 0) else {
        return;
    };
    let colors = [
        [225, 225, 225],
        [255, 90, 90],
        [90, 235, 110],
        [110, 150, 255],
    ];
    #[allow(clippy::cast_precision_loss)]
    for (channel, color) in colors.into_iter().enumerate() {
        let bins_for_channel = &cells[channel * bins..(channel + 1) * bins];
        let points: Vec<Pos2> = bins_for_channel
            .iter()
            .enumerate()
            .map(|(index, &count)| {
                #[allow(clippy::cast_precision_loss)]
                let x = rect.left() + rect.width() * (index as f32 + 0.5) / bins as f32;
                #[allow(clippy::cast_precision_loss)]
                let fraction = f32::from(count) / f32::from(peak);
                let y = rect.bottom() - rect.height() * fraction;
                pos2(x, y)
            })
            .collect();
        painter.add(Shape::line(
            points,
            Stroke::new(1.5, Color32::from_rgb(color[0], color[1], color[2])),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fm_protocol::{
        SCOPE_REPORT_HISTOGRAM_CELLS, SCOPE_REPORT_PARADE_CELLS, SCOPE_REPORT_VECTORSCOPE_CELLS,
        SCOPE_REPORT_WAVEFORM_CELLS,
    };

    fn report() -> ScopeReportMessage {
        ScopeReportMessage {
            server: fm_protocol::ServerIdentity {
                engine_id: "engine".into(),
                project_id: "project".into(),
                state_epoch: 1,
                log_id: "log".into(),
            },
            sequence: 7,
            frame: 42,
            settings: WireScopeMonitorSettings::default(),
            origin: MonitorFrameOrigin::Simulated,
            waveform: Some(vec![100; SCOPE_REPORT_WAVEFORM_CELLS]),
            parade: Some(vec![50; SCOPE_REPORT_PARADE_CELLS]),
            vectorscope: Some(vec![25; SCOPE_REPORT_VECTORSCOPE_CELLS]),
            histogram: Some(vec![10; SCOPE_REPORT_HISTOGRAM_CELLS]),
        }
    }

    #[test]
    fn draft_follows_server_changes_when_clean_and_keeps_unsaved_edits() {
        let mut window = ScopesWindow::default();
        let initial = WireScopeMonitorSettings::default();
        window.sync_settings(initial);
        assert_eq!(window.draft, initial);

        let mut edited = initial;
        edited.cadence_frames = 12;
        window.draft = edited;
        let server = WireScopeMonitorSettings::from_tokens("preview;waveform;-;1").unwrap();
        window.sync_settings(server);
        assert_eq!(window.draft, edited, "unsaved draft survives a server edit");
        assert_eq!(window.loaded, Some(server));

        // An applying edit whose server value arrives follows it once clean.
        window.draft = server;
        let undone = initial;
        window.sync_settings(undone);
        assert_eq!(window.draft, undone);
    }

    #[test]
    fn the_open_window_draws_controls_and_the_latest_report_without_sending() {
        let mut state = crate::hover_audit::bank_fixture();
        state.scope_report = Some(report());
        let mut shell = StudioShell::default();
        shell.open_scopes();
        assert!(shell.scopes_open());
        let context = egui::Context::default();
        context.begin_pass(egui::RawInput::default());
        let mut intents = Vec::new();
        shell.draw_scopes_window(&context, &state, &mut intents);
        let output = context.end_pass();
        assert!(intents.is_empty());
        assert!(!output.shapes.is_empty());
    }

    #[test]
    fn scope_panels_paint_every_scope_without_textures_or_panics() {
        let context = egui::Context::default();
        let report = report();
        context.begin_pass(egui::RawInput::default());
        let mut ui = egui::Ui::new(
            context.clone(),
            egui::Id::new("scope-report-test"),
            egui::UiBuilder::new()
                .layer_id(egui::LayerId::background())
                .max_rect(context.viewport_rect()),
        );
        ui.horizontal_wrapped(|ui| {
            for kind in 0..4 {
                draw_scope_cell(ui, Locale::ENGLISH, &report, kind);
            }
        });
        let output = context.end_pass();
        assert!(
            !output.shapes.is_empty(),
            "the scope cells should paint shapes"
        );
    }
}
