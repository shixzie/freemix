//! The Outputs panel's two independent multiview editors and live frames
//! (SW-011, Protocols 2.182, 2.184, and 2.185). Definitions are validated
//! and persisted by the daemon; this panel reads the replicated state, sends
//! one set, clear, or click-to-Preview request per click, and shows each
//! slot's latest live frame. Clicking or touching an input tile in that
//! frame maps the pointer to the frame's pixel and asks the daemon to select
//! that cell's input on Preview.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use egui::{RichText, Sense, TextureHandle, TextureOptions, Ui};
use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, MultiviewFrameImage, MultiviewFrameRequest, WireInputId,
    WireMultiviewConfidence, WireMultiviewConfidenceDisplay, WireMultiviewDefinition,
    WireMultiviewOverlays, WireMultiviewSlot, WireMultiviewSource, WireMultiviewView,
};
use fm_ui_model::i18n::{Arg, Msg};

use crate::gating::{Capability, Hint, unavailable_reason};
use crate::l10n::Locale;
use crate::theme::{muted_color, section_label};
use crate::{StudioConnectionStatus, StudioIntent, StudioUiState};

const MULTIVIEW_FRAME_WIDTH: u16 = 320;
const MULTIVIEW_FRAME_HEIGHT: u16 = 180;
const MULTIVIEW_FRAME_REFRESH: Duration = Duration::from_millis(750);
static NEXT_FRAME_REQUEST: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Uploaded live multiview frames by slot, keyed by request id so a
    /// repaint does not upload the same picture again.
    static MULTIVIEW_TEXTURES: RefCell<BTreeMap<u8, (String, TextureHandle)>> =
        const { RefCell::new(BTreeMap::new()) };
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct MultiviewDraft {
    name: String,
    columns: u8,
    rows: u8,
    sources: String,
    confidence: String,
    confidence_display: String,
    overlays: WireMultiviewOverlays,
    meters: String,
    local_error: Option<&'static str>,
}

impl Default for MultiviewDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            columns: 2,
            rows: 2,
            sources: "program,preview".into(),
            confidence: "none".into(),
            confidence_display: "inline".into(),
            overlays: WireMultiviewOverlays::NONE,
            meters: String::new(),
            local_error: None,
        }
    }
}

/// Local drafts for the two multiview slots, the last server state they
/// were loaded from, and the live-frame refresh cadence.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct MultiviewEditor {
    drafts: [MultiviewDraft; 2],
    seen: Vec<WireMultiviewSlot>,
    frame_requested_at: Option<Instant>,
    next_frame_slot: u8,
    /// Per-slot live-preview view selection (slot order).
    confidence_views: [bool; 2],
}

impl MultiviewEditor {
    fn sync(&mut self, state: &StudioUiState) {
        if self.seen == state.multiviews {
            return;
        }
        self.seen.clone_from(&state.multiviews);
        for slot in 1..=2 {
            let index = usize::from(slot - 1);
            if let Some(configured) = state.multiviews.iter().find(|entry| entry.slot == slot) {
                let definition = &configured.definition;
                self.drafts[index] = MultiviewDraft {
                    name: definition.name.clone(),
                    columns: definition.columns,
                    rows: definition.rows,
                    sources: definition
                        .sources
                        .iter()
                        .map(|source| match source {
                            WireMultiviewSource::Program => "program".to_owned(),
                            WireMultiviewSource::Preview => "preview".to_owned(),
                            WireMultiviewSource::Input(input) => format!("input:{input}"),
                            WireMultiviewSource::Mix(mix) => format!("mix:{mix}"),
                        })
                        .collect::<Vec<_>>()
                        .join(","),
                    confidence: match definition.confidence {
                        WireMultiviewConfidence::None => "none".to_owned(),
                        WireMultiviewConfidence::InputsOnly => "inputs_only".to_owned(),
                        WireMultiviewConfidence::SingleInput(input) => {
                            format!("single_input:{input}")
                        }
                    },
                    confidence_display: match definition.confidence_display {
                        WireMultiviewConfidenceDisplay::Inline => "inline".to_owned(),
                        WireMultiviewConfidenceDisplay::Separate => "separate".to_owned(),
                    },
                    overlays: definition.overlays,
                    meters: definition
                        .audio_meters
                        .iter()
                        .map(|source| source_summary(*source))
                        .collect::<Vec<_>>()
                        .join(","),
                    local_error: None,
                };
            } else if self.drafts[index].name.is_empty() {
                self.drafts[index].name = format!("Multiview {slot}");
            }
        }
    }
}

fn parse_source(value: &str) -> Option<WireMultiviewSource> {
    match value.trim() {
        "program" => Some(WireMultiviewSource::Program),
        "preview" => Some(WireMultiviewSource::Preview),
        value => {
            if let Some(input) = value.strip_prefix("input:") {
                return input
                    .parse::<core::num::NonZeroU128>()
                    .ok()
                    .map(|input| WireMultiviewSource::Input(WireInputId::new(input)));
            }
            if let Some(mix) = value.strip_prefix("mix:") {
                return mix
                    .parse::<u8>()
                    .ok()
                    .filter(|mix| (1..=16).contains(mix))
                    .map(WireMultiviewSource::Mix);
            }
            None
        }
    }
}

fn parse_sources(value: &str) -> Option<Vec<WireMultiviewSource>> {
    let sources: Option<Vec<_>> = value
        .split(',')
        .filter(|token| !token.trim().is_empty())
        .map(parse_source)
        .collect();
    let sources = sources?;
    (!sources.is_empty()).then_some(sources)
}

fn parse_confidence(value: &str) -> Option<WireMultiviewConfidence> {
    match value.trim() {
        "none" => Some(WireMultiviewConfidence::None),
        "inputs_only" => Some(WireMultiviewConfidence::InputsOnly),
        value => value
            .strip_prefix("single_input:")
            .and_then(|input| input.parse::<core::num::NonZeroU128>().ok())
            .map(|input| WireMultiviewConfidence::SingleInput(WireInputId::new(input))),
    }
}

fn parse_confidence_display(value: &str) -> Option<WireMultiviewConfidenceDisplay> {
    match value.trim() {
        "inline" => Some(WireMultiviewConfidenceDisplay::Inline),
        "separate" => Some(WireMultiviewConfidenceDisplay::Separate),
        _ => None,
    }
}

fn parse_meters(value: &str) -> Option<Vec<WireMultiviewSource>> {
    let value = value.trim();
    if value.is_empty() || value == "none" {
        return Some(Vec::new());
    }
    value
        .split(',')
        .filter(|token| !token.trim().is_empty())
        .map(parse_source)
        .collect()
}

fn view_token(view: WireMultiviewView) -> &'static str {
    match view {
        WireMultiviewView::Multiview => "multiview",
        WireMultiviewView::Confidence => "confidence",
    }
}

fn live_view(state: &StudioUiState, editor: &MultiviewEditor, index: usize) -> WireMultiviewView {
    let confidence_available = state.multiviews.iter().any(|entry| {
        entry.slot == u8::try_from(index + 1).unwrap_or(1)
            && !matches!(entry.definition.confidence, WireMultiviewConfidence::None)
    });
    if editor.confidence_views[index] && confidence_available {
        WireMultiviewView::Confidence
    } else {
        WireMultiviewView::Multiview
    }
}

fn source_summary(source: WireMultiviewSource) -> String {
    match source {
        WireMultiviewSource::Program => "program".to_owned(),
        WireMultiviewSource::Preview => "preview".to_owned(),
        WireMultiviewSource::Input(input) => format!("input:{input}"),
        WireMultiviewSource::Mix(mix) => format!("mix:{mix}"),
    }
}

fn confidence_summary(confidence: WireMultiviewConfidence) -> String {
    match confidence {
        WireMultiviewConfidence::None => "none".to_owned(),
        WireMultiviewConfidence::InputsOnly => "inputs_only".to_owned(),
        WireMultiviewConfidence::SingleInput(input) => format!("single_input:{input}"),
    }
}

fn overlays_summary(overlays: WireMultiviewOverlays) -> String {
    let mut parts = Vec::new();
    if overlays.labels {
        parts.push("labels");
    }
    if overlays.tally {
        parts.push("tally");
    }
    if overlays.clocks {
        parts.push("clocks");
    }
    if overlays.meters {
        parts.push("meters");
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join(",")
    }
}

fn summary_line(l: Locale, slot: &WireMultiviewSlot) -> String {
    let definition = &slot.definition;
    l.format(
        Msg::MultiviewConfigured,
        &[
            ("slot", Arg::Count(u64::from(slot.slot))),
            ("name", Arg::Str(&definition.name)),
            ("columns", Arg::Count(u64::from(definition.columns))),
            ("rows", Arg::Count(u64::from(definition.rows))),
            (
                "sources",
                Arg::Str(
                    &definition
                        .sources
                        .iter()
                        .map(|source| source_summary(*source))
                        .collect::<Vec<_>>()
                        .join(","),
                ),
            ),
            (
                "confidence",
                Arg::Str(&confidence_summary(definition.confidence)),
            ),
            (
                "confidence_display",
                Arg::Str(match definition.confidence_display {
                    WireMultiviewConfidenceDisplay::Inline => "inline",
                    WireMultiviewConfidenceDisplay::Separate => "separate",
                }),
            ),
            ("overlays", Arg::Str(&overlays_summary(definition.overlays))),
            (
                "meters",
                Arg::Str(&if definition.audio_meters.is_empty() {
                    "-".to_owned()
                } else {
                    definition
                        .audio_meters
                        .iter()
                        .map(|source| source_summary(*source))
                        .collect::<Vec<_>>()
                        .join(",")
                }),
            ),
        ],
    )
}

/// Requests the next configured slot's live frame at the refresh cadence.
fn request_live_frame(
    ui: &Ui,
    state: &StudioUiState,
    editor: &mut MultiviewEditor,
    intents: &mut Vec<StudioIntent>,
) {
    if !state.title_previews || state.connection_status != StudioConnectionStatus::Ready {
        return;
    }
    let configured = |slot: u8| state.multiviews.iter().any(|entry| entry.slot == slot);
    if !configured(1) && !configured(2) {
        return;
    }
    ui.ctx().request_repaint_after(MULTIVIEW_FRAME_REFRESH);
    if editor
        .frame_requested_at
        .is_some_and(|at| at.elapsed() < MULTIVIEW_FRAME_REFRESH)
    {
        return;
    }
    let start = if editor.next_frame_slot == 2 { 2 } else { 1 };
    let slot = if configured(start) {
        start
    } else if configured(3 - start) {
        3 - start
    } else {
        return;
    };
    let sequence = NEXT_FRAME_REQUEST.fetch_add(1, Ordering::Relaxed);
    let view = live_view(state, editor, usize::from(slot - 1));
    intents.push(StudioIntent::MultiviewFrame(MultiviewFrameRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: format!(
            "studio-multiview-frame-{slot}-{}-{sequence}",
            view_token(view)
        ),
        slot,
        view,
        width: MULTIVIEW_FRAME_WIDTH,
        height: MULTIVIEW_FRAME_HEIGHT,
    }));
    editor.frame_requested_at = Some(Instant::now());
    editor.next_frame_slot = 3 - slot;
}

/// Maps a pointer position inside `rect` to the rendered frame's half-open,
/// zero-based pixel coordinates. A pointer outside the picture or a
/// zero-sized frame maps to `None`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to width-1/height-1
fn preview_pixel_at(
    rect: egui::Rect,
    pos: egui::Pos2,
    width: u16,
    height: u16,
) -> Option<(u16, u16)> {
    if width == 0 || height == 0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return None;
    }
    if !rect.contains(pos) {
        return None;
    }
    let x = ((pos.x - rect.left()) / rect.width() * f32::from(width))
        .floor()
        .clamp(0.0, f32::from(width - 1)) as u16;
    let y = ((pos.y - rect.top()) / rect.height() * f32::from(height))
        .floor()
        .clamp(0.0, f32::from(height - 1)) as u16;
    Some((x, y))
}

/// Uploads a completed live multiview frame when its request id changed and
/// returns the texture handle to paint.
fn upload_frame_texture(ui: &Ui, slot: u8, image: &MultiviewFrameImage) -> Option<TextureHandle> {
    MULTIVIEW_TEXTURES.with(|cache| {
        let mut cache = cache.borrow_mut();
        let outdated = cache
            .get(&slot)
            .is_none_or(|(request_id, _)| request_id != &image.request_id);
        if outdated {
            let color = egui::ColorImage::from_rgba_unmultiplied(
                [usize::from(image.width), usize::from(image.height)],
                &image.rgba,
            );
            let texture =
                ui.ctx()
                    .load_texture(image.request_id.clone(), color, TextureOptions::LINEAR);
            cache.insert(slot, (image.request_id.clone(), texture));
        }
        cache.get(&slot).map(|(_, texture)| texture.clone())
    })
}

#[allow(clippy::too_many_lines)] // two independent slot editors with live frames
pub(crate) fn draw_multiviews(
    ui: &mut Ui,
    l: Locale,
    state: &StudioUiState,
    editor: &mut MultiviewEditor,
    intents: &mut Vec<StudioIntent>,
) {
    editor.sync(state);
    request_live_frame(ui, state, editor, intents);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(section_label(l.text(Msg::MultiviewSection)));
        if ui
            .add_enabled(
                !state.multiview_pending,
                egui::Button::new(l.text(Msg::MultiviewRefresh)),
            )
            .hint_in(
                l,
                l.text(Msg::MultiviewRefreshHover),
                Msg::MultiviewReasonPending.en(),
            )
            .clicked()
        {
            intents.push(StudioIntent::RequestMultiviewState);
        }
        if state.multiview_pending {
            ui.label(
                RichText::new(l.text(Msg::MultiviewPending))
                    .small()
                    .color(muted_color()),
            );
        }
    });
    if let Some(error) = &state.multiview_error {
        ui.label(
            RichText::new(l.format(Msg::MultiviewError, &[("error", Arg::Str(error))]))
                .small()
                .color(crate::theme::AMBER),
        );
    }
    for slot in 1..=2_u8 {
        let index = usize::from(slot - 1);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(
                    l.format(Msg::MultiviewSlot, &[("slot", Arg::Count(u64::from(slot)))]),
                )
                .strong(),
            );
            if let Some(configured) = state.multiviews.iter().find(|entry| entry.slot == slot) {
                ui.label(RichText::new(summary_line(l, configured)).small());
                let clear_reason = if state.multiview_pending {
                    Msg::MultiviewReasonPending.en()
                } else {
                    unavailable_reason(state, Capability::EditProject)
                };
                if ui
                    .add_enabled(
                        !state.multiview_pending && state.can_edit_project,
                        egui::Button::new(l.text(Msg::MultiviewClear)),
                    )
                    .hint_in(l, l.text(Msg::MultiviewClearHover), clear_reason)
                    .clicked()
                {
                    intents.push(StudioIntent::ClearMultiview { slot });
                }
            } else {
                ui.label(
                    RichText::new(l.text(Msg::MultiviewNone))
                        .small()
                        .color(muted_color()),
                );
            }
        });
        {
            let draft = &mut editor.drafts[index];
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut draft.name)
                        .desired_width(110.0)
                        .hint_text(l.text(Msg::MultiviewNameHint)),
                )
                .on_hover_text(l.text(Msg::MultiviewNameHover));
                ui.label(RichText::new(l.text(Msg::MultiviewColumns)).small());
                ui.add(egui::DragValue::new(&mut draft.columns).range(1..=4))
                    .on_hover_text(l.text(Msg::MultiviewColumnsHover));
                ui.label(RichText::new(l.text(Msg::MultiviewRows)).small());
                ui.add(egui::DragValue::new(&mut draft.rows).range(1..=4))
                    .on_hover_text(l.text(Msg::MultiviewRowsHover));
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut draft.sources)
                        .desired_width(220.0)
                        .hint_text(l.text(Msg::MultiviewSourcesHint)),
                )
                .on_hover_text(l.text(Msg::MultiviewSourcesHover));
                ui.add(
                    egui::TextEdit::singleline(&mut draft.confidence)
                        .desired_width(120.0)
                        .hint_text(l.text(Msg::MultiviewConfidenceHint)),
                )
                .on_hover_text(l.text(Msg::MultiviewConfidenceHover));
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut draft.confidence_display)
                        .desired_width(100.0)
                        .hint_text(l.text(Msg::MultiviewConfidenceDisplayHint)),
                )
                .on_hover_text(l.text(Msg::MultiviewConfidenceDisplayHover));
                ui.add(
                    egui::TextEdit::singleline(&mut draft.meters)
                        .desired_width(220.0)
                        .hint_text(l.text(Msg::MultiviewMetersHint)),
                )
                .on_hover_text(l.text(Msg::MultiviewMetersHover));
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut draft.overlays.labels, l.text(Msg::MultiviewLabels))
                    .on_hover_text(l.text(Msg::MultiviewLabelsHover));
                ui.checkbox(&mut draft.overlays.tally, l.text(Msg::MultiviewTally))
                    .on_hover_text(l.text(Msg::MultiviewTallyHover));
                ui.checkbox(&mut draft.overlays.clocks, l.text(Msg::MultiviewClocks))
                    .on_hover_text(l.text(Msg::MultiviewClocksHover));
                ui.checkbox(&mut draft.overlays.meters, l.text(Msg::MultiviewMeters))
                    .on_hover_text(l.text(Msg::MultiviewMetersCheckboxHover));
                if let Some(error) = draft.local_error {
                    ui.label(RichText::new(error).small().color(crate::theme::AMBER));
                }
            });
            if ui
                .add_enabled(
                    !state.multiview_pending,
                    egui::Button::new(l.text(Msg::MultiviewSet)),
                )
                .hint_in(
                    l,
                    l.text(Msg::MultiviewSetHover),
                    Msg::MultiviewReasonPending.en(),
                )
                .clicked()
            {
                let sources = parse_sources(&draft.sources);
                let confidence = parse_confidence(&draft.confidence);
                let confidence_display = parse_confidence_display(&draft.confidence_display);
                let meters = parse_meters(&draft.meters);
                match (sources, confidence, confidence_display, meters) {
                    (Some(sources), Some(confidence), Some(confidence_display), Some(meters))
                        if !draft.name.trim().is_empty() =>
                    {
                        let audio_meters = if draft.overlays.meters {
                            if meters.is_empty() {
                                sources.clone()
                            } else {
                                meters
                            }
                        } else {
                            Vec::new()
                        };
                        draft.meters = audio_meters
                            .iter()
                            .map(|source| source_summary(*source))
                            .collect::<Vec<_>>()
                            .join(",");
                        draft.local_error = None;
                        intents.push(StudioIntent::SetMultiview {
                            slot,
                            definition: WireMultiviewDefinition {
                                name: draft.name.trim().to_owned(),
                                columns: draft.columns,
                                rows: draft.rows,
                                sources,
                                confidence,
                                confidence_display,
                                overlays: draft.overlays,
                                audio_meters,
                            },
                        });
                    }
                    (None, ..) => draft.local_error = Some("Invalid multiview sources"),
                    (_, None, ..) => draft.local_error = Some("Invalid multiview confidence"),
                    (_, _, None, _) => {
                        draft.local_error = Some("Invalid multiview confidence display");
                    }
                    (_, _, _, None) => draft.local_error = Some("Invalid multiview meters"),
                    _ => draft.local_error = Some("Enter a multiview name"),
                }
            }
        }
        let configured_definition = state
            .multiviews
            .iter()
            .find(|entry| entry.slot == slot)
            .map(|entry| &entry.definition);
        let confidence_available = configured_definition.is_some_and(|definition| {
            !matches!(definition.confidence, WireMultiviewConfidence::None)
        });
        if confidence_available {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(l.text(Msg::MultiviewLiveFrame))
                        .small()
                        .color(muted_color()),
                );
                for (selected, view, label) in [
                    (
                        !editor.confidence_views[index],
                        WireMultiviewView::Multiview,
                        Msg::MultiviewViewMultiview,
                    ),
                    (
                        editor.confidence_views[index],
                        WireMultiviewView::Confidence,
                        Msg::MultiviewViewConfidence,
                    ),
                ] {
                    if ui
                        .selectable_label(selected, l.text(label))
                        .on_hover_text(l.text(Msg::MultiviewViewHover))
                        .clicked()
                    {
                        let confidence = view == WireMultiviewView::Confidence;
                        if editor.confidence_views[index] != confidence {
                            editor.confidence_views[index] = confidence;
                            editor.frame_requested_at = None;
                        }
                    }
                }
            });
        }
        let selected_view = live_view(state, editor, index);
        if configured_definition.is_some()
            && let Some(image) = state.multiview_frames[index].as_ref()
            && image.view == selected_view
            && let Some(texture) = upload_frame_texture(ui, slot, image)
        {
            if !confidence_available {
                ui.label(
                    RichText::new(l.text(Msg::MultiviewLiveFrame))
                        .small()
                        .color(muted_color()),
                );
            }
            let width = ui.available_width().min(240.0);
            let height = width * f32::from(image.height) / f32::from(image.width.max(1));
            let image_response = ui.add_enabled(
                state.can_select_preview,
                egui::Image::new(&texture)
                    .fit_to_exact_size(egui::vec2(width, height))
                    .sense(Sense::click()),
            );
            let response = if state.can_select_preview {
                image_response.on_hover_text(l.text(Msg::MultiviewLiveFrameHover))
            } else {
                image_response.on_disabled_hover_text(l.text(Msg::ReasonNoSelectPreview))
            };
            if response.clicked()
                && state.can_select_preview
                && let Some(pos) = response.interact_pointer_pos()
                && let Some((x, y)) =
                    preview_pixel_at(response.rect, pos, image.width, image.height)
            {
                intents.push(StudioIntent::MultiviewPreview {
                    slot,
                    view: image.view,
                    x,
                    y,
                    width: image.width,
                    height: image.height,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiview_source_and_confidence_tokens_parse_and_summarize() {
        assert_eq!(
            parse_sources("program, preview,input:7,mix:2").unwrap(),
            vec![
                WireMultiviewSource::Program,
                WireMultiviewSource::Preview,
                WireMultiviewSource::Input(WireInputId::new(
                    core::num::NonZeroU128::new(7).unwrap()
                )),
                WireMultiviewSource::Mix(2),
            ]
        );
        assert!(parse_sources("program,nope").is_none());
        assert!(parse_sources("mix:0").is_none());
        assert_eq!(
            parse_confidence("inputs_only"),
            Some(WireMultiviewConfidence::InputsOnly)
        );
        assert_eq!(
            parse_confidence("single_input:9"),
            Some(WireMultiviewConfidence::SingleInput(WireInputId::new(
                core::num::NonZeroU128::new(9).unwrap()
            )))
        );
        assert!(parse_confidence("nope").is_none());
        assert_eq!(
            overlays_summary(WireMultiviewOverlays {
                labels: true,
                tally: false,
                clocks: true,
                meters: false,
            }),
            "labels,clocks"
        );
    }

    #[test]
    fn editor_loads_configured_slots_into_drafts() {
        let mut state = StudioUiState::new(crate::StudioConnectionStatus::Ready);
        state.multiviews.push(WireMultiviewSlot {
            slot: 1,
            definition: WireMultiviewDefinition {
                name: "Studio A".into(),
                columns: 2,
                rows: 2,
                sources: vec![
                    WireMultiviewSource::Program,
                    WireMultiviewSource::Input(WireInputId::new(
                        core::num::NonZeroU128::new(7).unwrap(),
                    )),
                ],
                confidence: WireMultiviewConfidence::InputsOnly,
                confidence_display: WireMultiviewConfidenceDisplay::Separate,
                overlays: WireMultiviewOverlays {
                    labels: true,
                    tally: true,
                    clocks: false,
                    meters: false,
                },
                audio_meters: Vec::new(),
            },
        });
        let mut editor = MultiviewEditor::default();
        editor.sync(&state);
        assert_eq!(editor.drafts[0].name, "Studio A");
        assert_eq!(editor.drafts[0].sources, "program,input:7");
        assert_eq!(editor.drafts[0].confidence, "inputs_only");
        assert_eq!(editor.drafts[0].confidence_display, "separate");
        assert!(editor.drafts[0].overlays.labels);
        assert_eq!(editor.drafts[1].name, "Multiview 2");
    }

    #[test]
    fn pointer_positions_map_to_half_open_frame_pixels() {
        let rect = egui::Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(90.0, 60.0));
        assert_eq!(
            preview_pixel_at(rect, egui::pos2(10.0, 20.0), 64, 36),
            Some((0, 0))
        );
        assert_eq!(
            preview_pixel_at(rect, egui::pos2(49.9, 39.9), 64, 36),
            Some((31, 17))
        );
        assert_eq!(
            preview_pixel_at(rect, egui::pos2(50.0, 40.0), 64, 36),
            Some((32, 18))
        );
        assert_eq!(
            preview_pixel_at(rect, egui::pos2(89.9, 59.9), 64, 36),
            Some((63, 35))
        );
        assert_eq!(preview_pixel_at(rect, egui::pos2(9.9, 20.0), 64, 36), None);
        assert_eq!(
            preview_pixel_at(rect, egui::pos2(90.0, 20.0), 64, 36),
            Some((63, 0))
        );
        assert_eq!(preview_pixel_at(rect, egui::pos2(90.1, 20.0), 64, 36), None);
        assert_eq!(preview_pixel_at(rect, egui::pos2(10.0, 20.0), 0, 36), None);
    }
}
