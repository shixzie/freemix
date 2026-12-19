//! Studio's live scope monitor window (SW-010).
//!
//! The window edits the persisted monitoring session (point, selected
//! scopes, split orientation/share, and cadence) and draws the daemon's
//! latest lossy `scope_report` telemetry. Applying sends one
//! `SetScopeMonitor` project edit; the replicated `scope_monitor` field and
//! changed event synchronize the draft.

use std::time::Instant;

use egui::{
    Align2, Button, Color32, ComboBox, CornerRadius, DragValue, FontId, Grid, Painter, Pos2, Rect,
    RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2,
};
use fm_protocol::{
    MonitorFrameOrigin, MonitorTap, SCOPE_REPORT_BINS, ScopeReportMessage, WireScopeMonitorSettings,
};
use fm_types::{
    MAX_SCOPE_CADENCE_FRAMES, MIN_SCOPE_CADENCE_FRAMES, SCOPE_SPLIT_FULL_BASIS_POINTS,
    ScopeMonitorPoint, ScopeMonitorSplit, ScopeSplitOrientation,
};
use fm_ui_model::i18n::{Arg, Locale};

use crate::dock::ToolWindow;
use crate::gating::{Capability, Hint, unavailable_reason};
use crate::monitors::{self, Bus, PictureMode, letterbox};
use crate::pixel_sampler::{self, PixelSample, paint_sampler_crosshair};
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
    /// Whether hovering a live monitor picture samples pixels (SW-010).
    pub(crate) sampler_active: bool,
    /// The latest sampled pixel from a live monitor picture.
    pub(crate) sample: Option<PixelSample>,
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

    /// Samples pixel `(x, y)` from the live monitor image of `tap`, keeping
    /// the previous sample when that image is not available.
    pub(crate) fn sample_at(&mut self, tap: MonitorTap, state: &StudioUiState, x: u16, y: u16) {
        if let Some(sample) = pixel_sampler::sample_monitor_image(tap, &state.monitor_images, x, y)
        {
            self.sample = Some(sample);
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
        let sampler_active = self.scopes.sampler_active;
        if ui
            .selectable_label(
                sampler_active,
                l.text(fm_ui_model::i18n::Msg::ScopesSampler),
            )
            .on_hover_text(l.text(fm_ui_model::i18n::Msg::ScopesSamplerHover))
            .clicked()
        {
            self.scopes.sampler_active = !sampler_active;
        }
        if let Some(sample) = self.scopes.sample {
            let point = l.text(match sample.tap {
                MonitorTap::Program => fm_ui_model::i18n::Msg::PanelProgram,
                MonitorTap::Preview => fm_ui_model::i18n::Msg::PanelPreview,
            });
            let hex = sample.hex();
            let text = l.format(
                fm_ui_model::i18n::Msg::ScopesSample,
                &[
                    ("point", Arg::Str(point)),
                    ("x", Arg::Plain(u64::from(sample.x))),
                    ("y", Arg::Plain(u64::from(sample.y))),
                    ("red", Arg::Plain(u64::from(sample.red))),
                    ("green", Arg::Plain(u64::from(sample.green))),
                    ("blue", Arg::Plain(u64::from(sample.blue))),
                    ("luma", Arg::Plain(u64::from(sample.luma))),
                    ("cb", Arg::Plain(u64::from(sample.cb))),
                    ("cr", Arg::Plain(u64::from(sample.cr))),
                    ("hex", Arg::Str(hex.as_str())),
                ],
            );
            ui.horizontal(|ui| {
                let (swatch, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                ui.painter().rect_filled(
                    swatch,
                    CornerRadius::same(2),
                    Color32::from_rgb(sample.red, sample.green, sample.blue),
                );
                ui.label(RichText::new(text).small());
            });
        } else if sampler_active {
            ui.label(
                RichText::new(l.text(fm_ui_model::i18n::Msg::ScopesSamplerHint))
                    .small()
                    .color(muted_color()),
            );
        }
        ui.separator();
        let report = state.scope_report.as_ref();
        if let Some(report) = report {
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
        } else if view.scope_monitor.split.is_none() {
            ui.label(l.text(fm_ui_model::i18n::Msg::ScopesWaiting));
        }
        if let Some(split) = view.scope_monitor.split {
            self.draw_scope_split(ui, state, view, report, split);
        } else if let Some(report) = report {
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
        }
    }

    /// Draws the persisted video/scope split surface: the live monitoring
    /// point picture and the selected scope panels in the session's split
    /// orientation and share (SW-010). Hovering the picture samples pixels
    /// when the sampler is active.
    #[allow(clippy::too_many_lines)] // picture pane, sampler, and fitted panels
    fn draw_scope_split(
        &mut self,
        ui: &mut Ui,
        state: &StudioUiState,
        view: &fm_ui_model::ClientView,
        report: Option<&ScopeReportMessage>,
        split: ScopeMonitorSplit,
    ) {
        let l = self.locale;
        let width = ui.available_width().clamp(380.0, 560.0);
        let height = match split.orientation {
            ScopeSplitOrientation::Horizontal => 260.0,
            ScopeSplitOrientation::Vertical => 340.0,
        };
        let (total, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let (video_rect, scopes_rect) = split_rects(total, split);
        let painter = ui.painter_at(total);
        painter.rect_filled(
            video_rect,
            CornerRadius::same(4),
            Color32::from_rgb(10, 10, 14),
        );
        painter.rect_stroke(
            video_rect,
            CornerRadius::same(4),
            Stroke::new(1.0, border_color()),
            StrokeKind::Inside,
        );
        let point = report.map_or(view.scope_monitor.point, |report| report.settings.point);
        let monitor = match point {
            ScopeMonitorPoint::Program => Some((MonitorTap::Program, Bus::Program)),
            ScopeMonitorPoint::Preview => Some((MonitorTap::Preview, Bus::Preview)),
            ScopeMonitorPoint::Input(_) => None,
        };
        let picture =
            monitor.and_then(|(tap, _)| self.monitor_textures.picture_now(tap, Instant::now()));
        let native_runtime = self.monitor_textures.native_runtime();
        if let (Some((tap, bus)), Some(picture)) = (monitor, picture) {
            let caption = monitors::monitor_caption_for_state(
                l,
                bus,
                Some(picture.facts),
                Some(picture.state),
                native_runtime,
            );
            let plane = letterbox(
                video_rect.shrink(2.0),
                picture.facts.width,
                picture.facts.height,
            );
            if caption.picture != PictureMode::Hidden {
                let tint = if caption.picture == PictureMode::Live {
                    Color32::WHITE
                } else {
                    Color32::from_gray(70)
                };
                painter.image(
                    picture.texture,
                    plane,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    tint,
                );
            }
            if self.scopes.sampler_active
                && caption.picture == PictureMode::Live
                && let Some(pointer) = response.hover_pos()
                && plane.contains(pointer)
            {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                paint_sampler_crosshair(&painter, pointer);
                if let Some((x, y)) = pixel_sampler::pixel_coordinates(
                    pointer,
                    plane,
                    picture.facts.width,
                    picture.facts.height,
                ) {
                    self.scopes.sample_at(tap, state, x, y);
                }
            }
        } else {
            painter.text(
                video_rect.center(),
                Align2::CENTER_CENTER,
                l.text(fm_ui_model::i18n::Msg::ScopesNoPicture),
                FontId::proportional(10.5),
                muted_color(),
            );
        }
        painter.rect_filled(
            scopes_rect,
            CornerRadius::same(4),
            Color32::from_rgb(14, 14, 18),
        );
        painter.rect_stroke(
            scopes_rect,
            CornerRadius::same(4),
            Stroke::new(1.0, border_color()),
            StrokeKind::Inside,
        );
        if let Some(report) = report {
            let selected: Vec<usize> = (0..4)
                .filter(|kind| report.settings.scopes[*kind])
                .collect();
            if selected.is_empty() {
                painter.text(
                    scopes_rect.center(),
                    Align2::CENTER_CENTER,
                    l.text(fm_ui_model::i18n::Msg::ScopesNoSelection),
                    FontId::proportional(10.0),
                    muted_color(),
                );
            } else {
                let inner = scopes_rect.shrink(4.0);
                let gap = 6.0;
                let columns = if inner.width() >= inner.height() * 2.0 {
                    selected.len()
                } else {
                    selected.len().min(2)
                }
                .max(1);
                let rows = selected.len().div_ceil(columns).max(1);
                #[allow(clippy::cast_precision_loss)]
                let (columns_f, rows_f) = (columns as f32, rows as f32);
                let cell_width = ((inner.width() - gap * (columns_f - 1.0)) / columns_f).max(1.0);
                let cell_height = ((inner.height() - gap * (rows_f - 1.0)) / rows_f).max(1.0);
                for (slot, kind) in selected.iter().enumerate() {
                    #[allow(clippy::cast_precision_loss)]
                    let (col, row) = ((slot % columns) as f32, (slot / columns) as f32);
                    let cell = Rect::from_min_size(
                        pos2(
                            inner.left() + col * (cell_width + gap),
                            inner.top() + row * (cell_height + gap),
                        ),
                        vec2(cell_width, cell_height),
                    );
                    let title_height = cell_height.min(14.0);
                    let (title, hover) = scope_title(*kind);
                    let title_rect =
                        Rect::from_min_size(cell.min, vec2(cell.width(), title_height));
                    let _ = ui
                        .interact(
                            title_rect,
                            ui.id().with(("scope-split-title", slot)),
                            Sense::hover(),
                        )
                        .on_hover_text(l.text(hover));
                    painter.text(
                        pos2(title_rect.left() + 1.0, title_rect.center().y),
                        Align2::LEFT_CENTER,
                        l.text(title),
                        FontId::proportional(9.0),
                        muted_color(),
                    );
                    let panel =
                        Rect::from_min_max(pos2(cell.left(), cell.top() + title_height), cell.max);
                    if panel.width() >= 4.0 && panel.height() >= 4.0 {
                        paint_scope_panel(&painter, panel, report, *kind);
                    }
                }
            }
        } else {
            painter.text(
                scopes_rect.center(),
                Align2::CENTER_CENTER,
                l.text(fm_ui_model::i18n::Msg::ScopesWaiting),
                FontId::proportional(10.5),
                muted_color(),
            );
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

/// Splits `total` into its video and scope surfaces according to `split`,
/// separating them by a fixed gap and applying the basis-point shares to the
/// remaining extent.
#[must_use]
fn split_rects(total: Rect, split: ScopeMonitorSplit) -> (Rect, Rect) {
    const GAP: f32 = 6.0;
    let video = f32::from(split.video_basis_points) / f32::from(SCOPE_SPLIT_FULL_BASIS_POINTS);
    match split.orientation {
        ScopeSplitOrientation::Horizontal => {
            let available = (total.width() - GAP).max(0.0);
            let width = available * video;
            let video_rect =
                Rect::from_min_max(total.min, pos2(total.left() + width, total.bottom()));
            let scope_rect =
                Rect::from_min_max(pos2(video_rect.right() + GAP, total.top()), total.max);
            (video_rect, scope_rect)
        }
        ScopeSplitOrientation::Vertical => {
            let available = (total.height() - GAP).max(0.0);
            let height = available * video;
            let video_rect =
                Rect::from_min_max(total.min, pos2(total.right(), total.top() + height));
            let scope_rect =
                Rect::from_min_max(pos2(total.left(), video_rect.bottom() + GAP), total.max);
            (video_rect, scope_rect)
        }
    }
}

fn paint_scope_panel(painter: &Painter, rect: Rect, report: &ScopeReportMessage, kind: usize) {
    painter.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(10, 10, 14));
    match kind {
        0 => {
            if let Some(cells) = report.waveform.as_deref() {
                paint_trace(painter, rect, cells, 64, 64, [190, 255, 200], true);
            }
        }
        1 => {
            if let Some(cells) = report.parade.as_deref() {
                paint_parade(painter, rect, cells);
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
                paint_trace(painter, rect, cells, 64, 64, [225, 255, 215], false);
            }
        }
        _ => {
            if let Some(cells) = report.histogram.as_deref() {
                paint_histogram(painter, rect, cells);
            }
        }
    }
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0, border_color()),
        StrokeKind::Inside,
    );
}

fn draw_scope_cell(ui: &mut Ui, l: Locale, report: &ScopeReportMessage, kind: usize) {
    let (title, hover) = scope_title(kind);
    ui.vertical(|ui| {
        ui.label(RichText::new(l.text(title)).small().color(muted_color()))
            .on_hover_text(l.text(hover));
        let width = ui.available_width().clamp(120.0, 210.0);
        let height = (width * 0.72).max(90.0);
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        paint_scope_panel(&ui.painter_at(rect), rect, report, kind);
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
    fn split_rects_follow_orientation_share_and_gap() {
        let total = Rect::from_min_max(pos2(0.0, 0.0), pos2(406.0, 260.0));
        let horizontal = ScopeMonitorSplit {
            orientation: ScopeSplitOrientation::Horizontal,
            video_basis_points: 6_000,
            scope_basis_points: 4_000,
        };
        let (video, scopes) = split_rects(total, horizontal);
        assert!((video.width() - 240.0).abs() < 1e-4, "{video:?}");
        assert!((scopes.width() - 160.0).abs() < 1e-4, "{scopes:?}");
        assert!((scopes.left() - 246.0).abs() < 1e-4, "{scopes:?}");
        assert!((video.height() - total.height()).abs() < 1e-4);
        assert!((scopes.height() - total.height()).abs() < 1e-4);

        let vertical = ScopeMonitorSplit {
            orientation: ScopeSplitOrientation::Vertical,
            video_basis_points: 2_500,
            scope_basis_points: 7_500,
        };
        let tall = Rect::from_min_max(pos2(0.0, 0.0), pos2(300.0, 406.0));
        let (video, scopes) = split_rects(tall, vertical);
        assert!((video.height() - 100.0).abs() < 1e-4, "{video:?}");
        assert!((scopes.height() - 300.0).abs() < 1e-4, "{scopes:?}");
        assert!((scopes.top() - 106.0).abs() < 1e-4, "{scopes:?}");
    }

    #[test]
    fn split_surface_draws_selected_panels_and_sampler_reads_monitor_pixels() {
        use std::sync::Arc;
        let mut state = crate::hover_audit::bank_fixture();
        let settings = WireScopeMonitorSettings::from_tokens(
            "program;waveform,vectorscope;vertical:6000:4000;1",
        )
        .unwrap();
        if let Some(view) = state.view.as_mut() {
            view.scope_monitor = settings;
        }
        let mut report = report();
        report.settings = settings;
        state.scope_report = Some(report);
        let now = Instant::now();
        let image = fm_protocol::MonitorImage {
            tap: MonitorTap::Program,
            sequence: 1,
            frame: 7,
            input: fm_protocol::WireInputId::new(core::num::NonZeroU128::new(1).unwrap()),
            origin: MonitorFrameOrigin::Simulated,
            width: 2,
            height: 2,
            rgba: Arc::from(vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ]),
        };
        state.monitor_images[MonitorTap::Program.index()] = Some((image, now));
        let mut shell = StudioShell::default();
        shell.open_scopes();
        shell.scopes.sampler_active = true;
        shell.scopes.sample_at(MonitorTap::Program, &state, 0, 0);
        let sample = shell.scopes.sample.expect("sampled pixel");
        assert_eq!((sample.red, sample.green, sample.blue), (255, 0, 0));
        assert_eq!((sample.luma, sample.cb, sample.cr), (63, 102, 240));
        assert_eq!(sample.hex(), "#FF0000");
        // A click outside the picture keeps the previous reading.
        shell.scopes.sample_at(MonitorTap::Program, &state, 4, 0);
        assert_eq!(shell.scopes.sample, Some(sample));

        let context = egui::Context::default();
        context.begin_pass(egui::RawInput::default());
        shell.sync_monitor_images(&context, &state);
        let mut intents = Vec::new();
        shell.draw_scopes_window(&context, &state, &mut intents);
        let output = context.end_pass();
        assert!(intents.is_empty());
        assert!(!output.shapes.is_empty());
    }

    #[test]
    fn monitor_panel_sampler_returns_the_pixel_under_the_pointer() {
        use fm_ui_model::monitor_presentation::FrameFacts;

        let context = egui::Context::default();
        let draw = |events: Vec<egui::Event>| {
            context.begin_pass(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))),
                events,
                ..egui::RawInput::default()
            });
            let mut ui = egui::Ui::new(
                context.clone(),
                egui::Id::new("monitor-sampler-test"),
                egui::UiBuilder::new()
                    .layer_id(egui::LayerId::background())
                    .max_rect(context.viewport_rect()),
            );
            let picture = crate::monitors::MonitorPicture {
                texture: egui::TextureId::Managed(0),
                facts: FrameFacts {
                    origin: MonitorFrameOrigin::Simulated,
                    input: fm_protocol::WireInputId::new(core::num::NonZeroU128::new(1).unwrap()),
                    width: 640,
                    height: 360,
                    age: std::time::Duration::ZERO,
                },
                state: fm_ui_model::FrameState::Simulated,
            };
            let sampled = monitors::draw_monitor(
                &mut ui,
                Bus::Program,
                None,
                monitors::WellShape {
                    width: 320.0,
                    video_height: 180.0,
                    canvas: (16, 9),
                },
                Some(picture),
                false,
                crate::safe_areas::SafeAreaGuides::default(),
                true,
            );
            let output = context.end_pass();
            (output, sampled)
        };
        let _ = draw(vec![egui::Event::PointerMoved(pos2(160.0, 100.0))]);
        let (output, sampled) = draw(Vec::new());
        assert!(!output.shapes.is_empty());
        let (x, y) = sampled.expect("hovering a live monitor samples a pixel");
        assert!(x < 640 && y < 360);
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
