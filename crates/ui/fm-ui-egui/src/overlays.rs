//! Compact overlay channel cards for the side panel.

use egui::{Button, CornerRadius, Frame, Margin, RichText, Stroke, Ui, Vec2};
use fm_protocol::{
    OverlayBorderPreset, OverlayPositionPreset, OverlayTransitionKind, WireOverlayChannelId,
};
use fm_types::InputId;
use fm_ui_model::ClientView;
use fm_ui_model::overlay_workflow::{
    OverlayChannelAvailability, OverlayGate, OverlayIntent, OverlayRefusal, desired_overlay,
    desired_overlay_output_included, overlay_channel_availability, overlay_update_available,
    preview_source, queue_depth, realized_overlay,
};

use crate::gating::Hint;
use crate::l10n::{self, Msg};
use crate::monitors::label_for_input;
use crate::theme::{
    PROGRAM, Tone, accent_color, border_color, caption, field_label, mono, muted_color,
    raised_color, small_button, status_chip, text_color, text_dim_color,
};
use crate::{StudioIntent, StudioUiState, overlay_status};

/// The shared toolkit-free overlay session gate for the current UI state.
fn overlay_gate(state: &StudioUiState) -> OverlayGate {
    OverlayGate::from_control(state.control_gate())
}

/// The first session refusal in operator-facing English, matching the shared
/// gating wording; the state-specific explanation once every session gate
/// passes.
fn overlay_session_reason(gate: OverlayGate) -> &'static str {
    gate.base_refusal()
        .map_or(Msg::ReasonStateDisallows.en(), |refusal| refusal.english())
}

/// Adapts one accepted model overlay intent to the shell's emitted intent.
fn studio_intent(intent: OverlayIntent) -> StudioIntent {
    match intent {
        OverlayIntent::TakeOverlay { channel, source } => {
            StudioIntent::TakeOverlay { channel, source }
        }
        OverlayIntent::UpdateOverlay { channel, source } => {
            StudioIntent::UpdateOverlay { channel, source }
        }
        OverlayIntent::OverlayOff { channel } => StudioIntent::OverlayOff { channel },
        OverlayIntent::CycleOverlayTransition {
            channel,
            duration_frames,
        } => StudioIntent::CycleOverlayTransition {
            channel,
            duration_frames,
        },
        OverlayIntent::SetOverlayTransition {
            channel,
            transition,
            duration_frames,
        } => StudioIntent::SetOverlayTransition {
            channel,
            transition,
            duration_frames,
        },
        OverlayIntent::CycleOverlayPosition { channel } => {
            StudioIntent::CycleOverlayPosition { channel }
        }
        OverlayIntent::CycleOverlayBorder { channel } => {
            StudioIntent::CycleOverlayBorder { channel }
        }
        OverlayIntent::QueueOverlay { channel, source } => {
            StudioIntent::QueueOverlay { channel, source }
        }
        OverlayIntent::TakeNextOverlay { channel } => StudioIntent::TakeNextOverlay { channel },
        OverlayIntent::ToggleOverlayOutput { channel, output } => {
            StudioIntent::ToggleOverlayOutput { channel, output }
        }
    }
}

/// Resolves one model overlay intent against the gate and view, mapping an
/// accepted intent to the shell's emitted intent.
fn resolved_intent(
    gate: OverlayGate,
    view: Option<&ClientView>,
    intent: OverlayIntent,
) -> Option<StudioIntent> {
    gate.resolve(view, intent).ok().map(studio_intent)
}

/// What a profile's key for overlay channel `channel_number` does (vMix's
/// `OverlayInputN`): off while the channel is on, else the Preview input on
/// it; `None` while the overlay keys are unavailable.
pub(crate) fn toggle_intent(state: &StudioUiState, channel_number: u8) -> Option<StudioIntent> {
    let gate = overlay_gate(state);
    let channel = WireOverlayChannelId::new(channel_number)?;
    gate.toggle_intent(state.view.as_ref(), channel)
        .ok()
        .map(studio_intent)
}

/// The specific reason when session gates pass, the session reason otherwise.
fn why(enabled: bool, session: &'static str, specific: &'static str) -> &'static str {
    if enabled { specific } else { session }
}

pub(crate) fn draw_overlays(
    ui: &mut Ui,
    state: &StudioUiState,
    duration_frames: u32,
    intents: &mut Vec<StudioIntent>,
) {
    let l = l10n::locale(ui.ctx());
    let gate = overlay_gate(state);
    ui.add(egui::Label::new(caption(l.text(Msg::OverlaysIntro))).wrap())
        .on_hover_text(l.text(Msg::OverlaysIntroHover));
    ui.add_space(2.0);
    // Eight rows stay compact so the side panel keeps room for outputs; a
    // row grows only while its details are open.
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = OVERLAY_ROW_GAP;
        for channel_number in 1_u8..=8 {
            draw_overlay_channel(ui, state, gate, channel_number, duration_frames, intents);
        }
    });
}

/// The row's `TAKE` key: accent-filled only while it can act, so a TAKE
/// that cannot (disconnected, no permission, no Preview source) reads as an
/// unlit key like every other disabled key; its tooltip gives the reason.
fn take_key(text: &str, enabled: bool) -> Button<'static> {
    let key = small_button(text).min_size(Vec2::new(0.0, OVERLAY_ROW_HEIGHT - 2.0));
    if enabled {
        key.fill(crate::theme::ACCENT_FILL)
            .stroke(Stroke::new(1.0, accent_color().gamma_multiply(0.6)))
    } else {
        key
    }
}

/// `msg` with the active key profile's key for overlay channel
/// `channel_number`, when it has one.
fn overlay_key_hint(
    state: &StudioUiState,
    l: crate::l10n::Locale,
    msg: Msg,
    channel_number: u8,
) -> String {
    state.console_keymap().hint(
        l,
        l.text(msg),
        crate::console_keymap::ConsoleAction::Overlay(channel_number),
    )
}

/// Vertical gap between overlay rows.
const OVERLAY_ROW_GAP: f32 = 4.0;
/// Height of an overlay row's header controls.
const OVERLAY_ROW_HEIGHT: f32 = 20.0;

/// Operator state of one overlay channel derived from desired and confirmed
/// flags, as catalog English (worded in the console language when drawn).
const fn overlay_state_label(desired_active: bool, confirmed_active: bool) -> (&'static str, bool) {
    match (desired_active, confirmed_active) {
        (true, true) => (Msg::OverlayOnAir.en(), true),
        (true, false) => (Msg::OverlayTaking.en(), false),
        (false, true) => (Msg::OverlayClearing.en(), false),
        (false, false) => (Msg::StreamOff.en(), false),
    }
}

#[allow(clippy::too_many_lines)] // one immediate-mode region
fn draw_overlay_channel(
    ui: &mut Ui,
    state: &StudioUiState,
    gate: OverlayGate,
    channel_number: u8,
    duration_frames: u32,
    intents: &mut Vec<StudioIntent>,
) {
    let l = l10n::locale(ui.ctx());
    let channel = WireOverlayChannelId::new(channel_number)
        .expect("Studio renders only overlay channels 1 through 8");
    let view = state.view.as_ref();
    let desired = desired_overlay(view, channel).ok();
    let realized = realized_overlay(view, channel).ok().flatten();
    let source = preview_source(view);
    let availability = overlay_channel_availability(gate, view, channel);
    let enabled = gate.base_refusal().is_none();
    let reason = overlay_session_reason(gate);
    let desired_active = availability.desired_active;
    let confirmed_active = availability.confirmed_active;
    let synchronized = view.is_some();
    let (state_label, on_air) = if synchronized {
        overlay_state_label(desired_active, confirmed_active)
    } else {
        (Msg::StatusNoState.en(), false)
    };
    // The channel's state reads as the console's other status chips (the
    // recorders' and streams'): solid red on air, amber while changing, an
    // unlit inset when off.
    let state_tone = if on_air {
        Tone::OnAir
    } else if desired_active != confirmed_active {
        Tone::Pending
    } else {
        Tone::Idle
    };
    Frame::new()
        .fill(raised_color())
        .stroke(Stroke::new(
            crate::theme::line_width(),
            if on_air {
                PROGRAM.gamma_multiply(0.6)
            } else {
                border_color()
            },
        ))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            ui.spacing_mut().interact_size.y = OVERLAY_ROW_HEIGHT;
            let id = ui.make_persistent_id(("studio-overlay-channel", channel_number));
            egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                id,
                desired_active,
            )
            .show_header(ui, |ui| {
                ui.label(
                    RichText::new(format!("O{channel_number}"))
                        .size(12.5)
                        .strong()
                        .color(text_color()),
                );
                let state_text = l.tr(state_label);
                let width = crate::theme::pill_width(ui, state_text).max(56.0);
                status_chip(ui, state_text, state_tone, width);
                let source_name = desired
                    .and_then(|overlay| overlay.source)
                    .zip(view)
                    .map(|(source, view)| label_for_input(l, view, source));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // `TAKE OFF` sits right of `TAKE` but is created after
                    // it, so Tab visits the row's keys left to right.
                    let off_text = RichText::new(l.text(Msg::OverlayOffKey))
                        .size(crate::theme::legible(11.0))
                        .strong();
                    let off_width = ui
                        .painter()
                        .layout_no_wrap(
                            l.text(Msg::OverlayOffKey).to_owned(),
                            egui::FontId::proportional(crate::theme::legible(11.0)),
                            text_color(),
                        )
                        .size()
                        .x
                        + 2.0 * ui.spacing().button_padding.x
                        + 2.0;
                    let off_slot = ui
                        .allocate_exact_size(
                            Vec2::new(off_width, OVERLAY_ROW_HEIGHT - 2.0),
                            egui::Sense::hover(),
                        )
                        .0;
                    let take_enabled = availability.take;
                    let take_reason = if source.is_some() {
                        OverlayRefusal::UnknownChannel(channel).english()
                    } else {
                        OverlayRefusal::NoPreviewSource.english()
                    };
                    if ui
                        .add_enabled(take_enabled, take_key(l.text(Msg::TakeKey), take_enabled))
                        .hint(
                            &overlay_key_hint(state, l, Msg::OverlayTakeHover, channel_number),
                            why(enabled, reason, take_reason),
                        )
                        .clicked()
                        && let Some(source) = source
                        && let Some(intent) = resolved_intent(
                            gate,
                            view,
                            OverlayIntent::TakeOverlay { channel, source },
                        )
                    {
                        intents.push(intent);
                    }
                    if ui
                        .add_enabled_ui(availability.off, |ui| {
                            ui.put(
                                off_slot,
                                Button::new(off_text)
                                    .min_size(Vec2::new(0.0, OVERLAY_ROW_HEIGHT - 2.0)),
                            )
                        })
                        .inner
                        .hint(
                            &overlay_key_hint(state, l, Msg::OverlayOffHover, channel_number),
                            why(enabled, reason, OverlayRefusal::AlreadyOff.english()),
                        )
                        .clicked()
                        && let Some(intent) =
                            resolved_intent(gate, view, OverlayIntent::OverlayOff { channel })
                    {
                        intents.push(intent);
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(source_name.unwrap_or_else(|| {
                                l.text(if synchronized {
                                    Msg::OverlayNoSource
                                } else {
                                    Msg::RowNotSynchronized
                                })
                                .to_owned()
                            }))
                            .size(crate::theme::legible(11.5))
                            .color(text_dim_color()),
                        )
                        .truncate(),
                    );
                });
            })
            .body_unindented(|ui| {
                draw_overlay_details(
                    ui,
                    state,
                    OverlayChannelContext {
                        channel,
                        channel_number,
                        desired,
                        realized,
                        source,
                        availability,
                        gate,
                        duration_frames,
                        enabled,
                    },
                    intents,
                );
            })
            .0
            .on_hover_text(l.text(Msg::OverlayDetailsToggleHover));
        });
}

#[derive(Clone, Copy)]
struct OverlayChannelContext<'a> {
    channel: WireOverlayChannelId,
    channel_number: u8,
    desired: Option<&'a fm_ui_model::OverlayStatus>,
    realized: Option<&'a fm_ui_model::OverlayStatus>,
    source: Option<InputId>,
    availability: OverlayChannelAvailability,
    gate: OverlayGate,
    duration_frames: u32,
    enabled: bool,
}

#[allow(clippy::too_many_lines)] // one immediate-mode region
fn draw_overlay_details(
    ui: &mut Ui,
    state: &StudioUiState,
    context: OverlayChannelContext<'_>,
    intents: &mut Vec<StudioIntent>,
) {
    let OverlayChannelContext {
        channel,
        channel_number,
        desired,
        realized,
        source,
        availability,
        gate,
        duration_frames,
        enabled,
    } = context;
    let reason = overlay_session_reason(gate);
    let l = l10n::locale(ui.ctx());
    let view = state.view.as_ref();
    ui.horizontal_wrapped(|ui| {
        let update = if availability.update {
            source.and_then(|source| {
                resolved_intent(gate, view, OverlayIntent::UpdateOverlay { channel, source })
            })
        } else {
            None
        };
        if ui
            .add_enabled(update.is_some(), small_button(l.text(Msg::UpdateKey)))
            .hint(
                l.text(Msg::OverlayUpdateHover),
                why(enabled, reason, OverlayRefusal::UpdateUnavailable.english()),
            )
            .clicked()
            && let Some(update) = update
        {
            intents.push(update);
        }
        let queued = queue_depth(view, channel).unwrap_or(0);
        let queue_reason = if source.is_some() {
            OverlayRefusal::QueueFull(channel).english()
        } else {
            OverlayRefusal::NoPreviewSource.english()
        };
        if ui
            .add_enabled(availability.queue, small_button(format!("Q+{queued}")))
            .hint(
                l.text(Msg::OverlayQueueHover),
                why(enabled, reason, queue_reason),
            )
            .clicked()
            && let Some(source) = source
            && let Some(intent) =
                resolved_intent(gate, view, OverlayIntent::QueueOverlay { channel, source })
        {
            intents.push(intent);
        }
        if ui
            .add_enabled(availability.next, small_button(l.text(Msg::NextKey)))
            .hint(
                l.text(Msg::OverlayNextHover),
                why(
                    enabled,
                    reason,
                    OverlayRefusal::QueueEmpty(channel).english(),
                ),
            )
            .clicked()
            && let Some(intent) =
                resolved_intent(gate, view, OverlayIntent::TakeNextOverlay { channel })
        {
            intents.push(intent);
        }
        let transition = desired.map_or(OverlayTransitionKind::Cut, |overlay| overlay.transition);
        let names = crate::transitions::overlay_name(transition);
        let response = ui
            .add_enabled(availability.transition, small_button(l.text(names.short)))
            .hint(
                &format!(
                    "{}\n{}",
                    l.text(names.name),
                    l.text(Msg::OverlayTransitionHover)
                ),
                reason,
            );
        if response.clicked()
            && let Some(intent) = resolved_intent(
                gate,
                view,
                OverlayIntent::CycleOverlayTransition {
                    channel,
                    duration_frames,
                },
            )
        {
            intents.push(intent);
        }
        // The picker opens below its key (above it when there is no room
        // below), never at the pointer over the row it edits.
        egui::Popup::context_menu(&response)
            .anchor(&response)
            .align(egui::RectAlign::BOTTOM_START)
            .align_alternatives(&[egui::RectAlign::TOP_START, egui::RectAlign::LEFT_START])
            .gap(4.0)
            .show(|ui| {
                crate::transitions::draw_overlay_transition_menu(
                    ui,
                    (channel, transition, duration_frames),
                    (availability.transition, reason),
                    intents,
                );
            });
        let position = desired.map_or(OverlayPositionPreset::FullFrame, |overlay| overlay.position);
        let border = desired.map_or(OverlayBorderPreset::None, |overlay| overlay.border);
        if ui
            .add_enabled(
                availability.position,
                small_button(l.text(overlay_status::position_label(position))),
            )
            .hint(l.text(Msg::OverlayPositionHover), reason)
            .clicked()
            && let Some(intent) =
                resolved_intent(gate, view, OverlayIntent::CycleOverlayPosition { channel })
        {
            intents.push(intent);
        }
        if ui
            .add_enabled(
                availability.border,
                small_button(l.text(overlay_status::border_label(border))),
            )
            .hint(l.text(Msg::OverlayBorderHover), reason)
            .clicked()
            && let Some(intent) =
                resolved_intent(gate, view, OverlayIntent::CycleOverlayBorder { channel })
        {
            intents.push(intent);
        }
    });
    let outputs = view.map(|view| view.outputs.as_slice());
    match outputs {
        Some(outputs) if !outputs.is_empty() => {
            ui.horizontal_wrapped(|ui| {
                ui.label(field_label(l.text(Msg::OverlayOutputs)));
                for output in outputs {
                    let mut included =
                        desired_overlay_output_included(view, channel, output.output)
                            .unwrap_or(false);
                    if ui
                        .add_enabled(
                            availability.outputs,
                            egui::Checkbox::new(
                                &mut included,
                                RichText::new(&output.name).size(crate::theme::legible(11.0)),
                            ),
                        )
                        .hint(
                            l.text(Msg::OverlayOutputHover),
                            why(enabled, reason, Msg::ReasonOverlayNotTaken.en()),
                        )
                        .changed()
                        && let Some(intent) = resolved_intent(
                            gate,
                            view,
                            OverlayIntent::ToggleOverlayOutput {
                                channel,
                                output: output.output,
                            },
                        )
                    {
                        intents.push(intent);
                    }
                }
            });
        }
        Some(_) => {
            ui.label(
                RichText::new(l.text(Msg::OverlayOutputsNone))
                    .size(crate::theme::legible(10.0))
                    .color(muted_color()),
            );
        }
        None => {
            ui.label(
                RichText::new(l.text(Msg::OverlayOutputsUnsynced))
                    .size(crate::theme::legible(10.0))
                    .color(muted_color()),
            );
        }
    }
    ui.add(
        egui::Label::new(
            mono(overlay_status::format(
                l,
                channel_number,
                desired,
                realized,
                |input| {
                    view.map_or_else(
                        || crate::monitors::fallback_input_name(l, input),
                        |view| label_for_input(l, view, input),
                    )
                },
            ))
            .size(crate::theme::legible(9.5))
            .color(muted_color()),
        )
        .wrap(),
    );
}

/// Compatibility adapter for callers holding a precomputed session gate and
/// desired status instead of a synchronized view; delegates the channel/source
/// rules to `overlay_update_available`.
#[allow(dead_code)] // retained for tests and callers with a precomputed gate
pub(crate) fn overlay_update_intent(
    enabled: bool,
    channel: WireOverlayChannelId,
    desired: Option<&fm_ui_model::OverlayStatus>,
    source: Option<InputId>,
) -> Option<StudioIntent> {
    if !enabled || !overlay_update_available(desired, source) {
        return None;
    }
    source.map(|source| StudioIntent::UpdateOverlay { channel, source })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_state_label_separates_desired_and_confirmed() {
        assert_eq!(overlay_state_label(true, true), ("ON AIR", true));
        assert_eq!(overlay_state_label(true, false), ("TAKING", false));
        assert_eq!(overlay_state_label(false, true), ("CLEARING", false));
        assert_eq!(overlay_state_label(false, false), ("OFF", false));
    }
}
