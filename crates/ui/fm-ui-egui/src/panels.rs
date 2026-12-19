//! The Recording & streams and Stingers panels' parts: recorder status,
//! Stinger slot cards, and their pure presentation helpers.

use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Sense, Stroke, StrokeKind, Ui, Vec2, pos2,
};
use fm_protocol::WireStingerSlotId;
pub(crate) use fm_ui_model::stinger_presentation::{
    StingerCardClick, StingerSlotState, stinger_card_click, stinger_slot_state,
};
use fm_ui_model::stinger_presentation::{
    stinger_card_tooltip, stinger_slot_presentation as model_slot_presentation,
    stinger_slot_tone as model_slot_tone,
};

use crate::gating::{Capability, unavailable_reason};
use crate::l10n::{self, Msg, frames};
use crate::stinger_config::{self, StingerEditor};
use crate::theme::{
    PREVIEW, Tone, accent_color, border_color, border_strong_color, caption, elided,
    graphite_color, mono, muted_color, paint_lamp, section_label, text_color, text_dim_color,
    widget_hover_color,
};
use crate::{
    RecordingAction, StudioIntent, StudioShell, StudioUiState, TransitionGate, outputs,
    transition_availability,
};

pub(crate) const STREAMS_NONE_CONFIGURED: &str = Msg::StreamsNoneConfigured.en();

impl StudioShell {
    /// Draws the recorder status rows and returns the selected action.
    ///
    /// Each row exposes exactly one action for the authoritative desired flag
    /// and keeps it disabled while an earlier recording intent is unresolved.
    #[allow(clippy::unused_self)] // the panel reads immutable state; the shell receiver matches `draw_inputs`
    pub fn draw_recording(
        &mut self,
        ui: &mut Ui,
        state: &StudioUiState,
    ) -> Option<RecordingAction> {
        outputs::draw_recorders(ui, state)
    }
}

pub(crate) use fm_ui_model::output_presentation::{
    latest_stream_sample, stream_diagnostics_text as stream_row_text, streams_show_none_configured,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct StingerSlotPresentation {
    pub(crate) label: &'static str,
    pub(crate) color: Color32,
    pub(crate) ready: bool,
}

pub(crate) fn stinger_slot_presentation(state: StingerSlotState) -> StingerSlotPresentation {
    let model = model_slot_presentation(state);
    StingerSlotPresentation {
        label: model.label,
        color: Tone::from(model.tone).color(),
        ready: model.ready,
    }
}

/// Lamp tone of one Stinger slot state.
pub(crate) fn stinger_slot_tone(state: StingerSlotState) -> Tone {
    model_slot_tone(state).into()
}

const STINGER_CARD_HEIGHT: f32 = 50.0;

pub(crate) fn draw_stingers(
    ui: &mut Ui,
    state: &StudioUiState,
    editor: &mut StingerEditor,
    duration_frames: u32,
    intents: &mut Vec<StudioIntent>,
) {
    let can_fire = transition_availability(TransitionGate::from_state(state)).stinger();
    let reason = unavailable_reason(state, Capability::Transition);
    let l = l10n::locale(ui.ctx());
    ui.add(egui::Label::new(caption(l.text(Msg::StingersIntro))).wrap());
    ui.add_space(2.0);
    let stingers = state.view.as_ref().map(|view| view.stingers.as_slice());
    let gap = 6.0;
    let width = ((ui.available_width() - gap) / 2.0).floor().max(80.0);
    for row in [[1_u8, 2], [3, 4], [5, 6], [7, 8]] {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for slot in row {
                let slot_state = stinger_slot_state(stingers, slot);
                let media = state.view.as_ref().and_then(|view| {
                    stinger_config::configured_stinger(view, slot)
                        .map(|status| crate::monitors::label_for_input(l, view, status.media_input))
                });
                let card = StingerCard {
                    slot,
                    state: slot_state,
                    media: media.as_deref(),
                    selected: editor.slot == slot,
                    can_fire,
                    reason,
                    width,
                };
                match draw_stinger_card(ui, &card) {
                    Some(StingerCardClick::Fire) => intents.push(StudioIntent::Stinger {
                        slot: WireStingerSlotId::new(slot)
                            .expect("Studio renders only Stinger slots 1 through 8"),
                        duration_frames,
                    }),
                    Some(StingerCardClick::Configure) if editor.slot != slot => {
                        editor.slot = slot;
                        editor.media = None;
                    }
                    Some(StingerCardClick::Configure) | None => {}
                }
            }
        });
    }
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.label(section_label(l.text(Msg::Duration)));
        ui.label(
            mono(frames(l, duration_frames))
                .size(crate::theme::legible(11.5))
                .color(text_color()),
        );
        ui.add(egui::Label::new(caption(l.text(Msg::StingerDurationShared))).truncate());
    });
}

struct StingerCard<'a> {
    slot: u8,
    state: StingerSlotState,
    media: Option<&'a str>,
    selected: bool,
    can_fire: bool,
    reason: &'a str,
    width: f32,
}

/// One fixed-size Stinger slot card; returns the click meaning, if clicked.
fn draw_stinger_card(ui: &mut Ui, card: &StingerCard<'_>) -> Option<StingerCardClick> {
    let l = l10n::locale(ui.ctx());
    let presentation = stinger_slot_presentation(card.state);
    let tone = stinger_slot_tone(card.state);
    let click = stinger_card_click(presentation.ready, card.can_fire);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(card.width, STINGER_CARD_HEIGHT), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fires = click == StingerCardClick::Fire;
        let hovered = response.hovered();
        let fill = if fires && response.is_pointer_button_down_on() {
            PREVIEW.gamma_multiply(0.25)
        } else if hovered {
            widget_hover_color()
        } else if fires {
            PREVIEW.gamma_multiply(0.10)
        } else {
            graphite_color()
        };
        painter.rect_filled(rect, CornerRadius::same(4), fill);
        let stroke = if response.has_focus() {
            Stroke::new(crate::theme::focus_ring_width(), accent_color())
        } else if card.selected {
            Stroke::new(1.5, accent_color().gamma_multiply(0.8))
        } else if tone == Tone::Idle {
            Stroke::new(
                crate::theme::line_width(),
                if hovered {
                    border_strong_color()
                } else {
                    border_color()
                },
            )
        } else {
            Stroke::new(
                crate::theme::line_width(),
                tone.color()
                    .gamma_multiply(if hovered { 0.9 } else { 0.55 }),
            )
        };
        painter.rect_stroke(rect, CornerRadius::same(4), stroke, StrokeKind::Inside);
        painter.text(
            pos2(rect.min.x + 9.0, rect.min.y + 13.0),
            Align2::LEFT_CENTER,
            format!("S{}", card.slot),
            FontId::new(13.0, FontFamily::Monospace),
            if tone == Tone::Idle {
                text_dim_color()
            } else {
                text_color()
            },
        );
        let label = elided(
            painter,
            l.tr(presentation.label),
            FontId::new(9.5, FontFamily::Proportional),
            tone.color(),
            rect.width() - 60.0,
        );
        let label_pos = pos2(
            rect.max.x - 9.0 - label.size().x,
            rect.min.y + 13.0 - label.size().y / 2.0,
        );
        paint_lamp(
            painter,
            pos2(label_pos.x - 9.0, rect.min.y + 13.0),
            3.5,
            tone,
        );
        painter.galley(label_pos, label, tone.color());
        let (media, color) = match (card.media, card.state) {
            (Some(media), _) => (media, text_dim_color()),
            (None, StingerSlotState::Unavailable) => {
                (l.text(Msg::StingerStateNotSynced), muted_color())
            }
            (None, _) => (l.text(Msg::StingerEmptySlot), muted_color()),
        };
        let media = elided(
            painter,
            media,
            FontId::new(11.0, FontFamily::Proportional),
            color,
            rect.width() - 18.0,
        );
        painter.galley(pos2(rect.min.x + 9.0, rect.max.y - 20.0), media, color);
    }
    response
        .on_hover_text(stinger_card_tooltip(
            l,
            card.slot,
            card.state,
            card.media,
            card.reason,
            click,
        ))
        .clicked()
        .then_some(click)
}
