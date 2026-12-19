//! Draws a cue's standby/fire preview; the pure walk and wording live in
//! [`fm_ui_model::cue_preview`].
//!
//! [`Show::from_view_and_project`] walks the chain a GO of one cue runs over
//! a local copy of the replicated show and describes each step. This module
//! only adapts the state into that model and paints the resulting lines.

use egui::{RichText, Ui};
pub(crate) use fm_ui_model::cue_preview::{CuePreview, Issue, LineKind, Show, preview, summary};

use crate::StudioUiState;
use crate::l10n::{Arg, Locale, Msg};
use crate::theme::{AMBER, ERROR, caption, legible, muted_color, text_dim_color};

/// The preview show of `state`, once its view and project state are synced.
pub(crate) fn show_of(state: &StudioUiState) -> Option<Show> {
    let view = state.view.as_ref()?;
    let project = state.project_state.as_ref()?;
    Some(Show::from_view_and_project(
        view,
        project,
        state.control_gate(),
    ))
}

/// Draws `preview`'s lines (at most `max_lines`, then how many more) and
/// its summary.
pub(crate) fn draw_lines(ui: &mut Ui, l: Locale, preview: &CuePreview, max_lines: usize) {
    if preview.lines.is_empty() {
        ui.label(caption(l.text(Msg::CuePvEmpty)));
        return;
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let size = legible(11.0);
        for line in preview.lines.iter().take(max_lines) {
            let (indent, text) = match line.kind {
                LineKind::Action => (12, RichText::new(&line.text).size(size)),
                LineKind::Wait | LineKind::Follow => (
                    0,
                    RichText::new(&line.text)
                        .size(size)
                        .strong()
                        .color(text_dim_color()),
                ),
            };
            indented(ui, indent, text);
            for issue in &line.issues {
                let (text, color) = match issue {
                    Issue::Refused(text) => (text, ERROR),
                    Issue::Denied(text) | Issue::Caution(text) => (text, AMBER),
                    Issue::NoChange(text) => (text, muted_color()),
                };
                indented(
                    ui,
                    indent + 14,
                    RichText::new(text).size(legible(10.5)).color(color),
                );
            }
        }
        let hidden = preview.lines.len().saturating_sub(max_lines);
        if hidden > 0 {
            ui.label(caption(
                l.format(Msg::CuePvMore, &[("count", Arg::from(hidden))]),
            ));
        }
        if let Some(note) = summary(l, preview) {
            let color = if preview.denied || preview.refuses_go {
                ERROR
            } else {
                AMBER
            };
            ui.label(
                RichText::new(note)
                    .size(legible(10.5))
                    .strong()
                    .color(color),
            );
        }
    });
}

/// One wrapping label, `indent` points in from the leading edge.
fn indented(ui: &mut Ui, indent: i8, text: RichText) {
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: indent,
            ..egui::Margin::ZERO
        })
        .show(ui, |ui| {
            ui.add(egui::Label::new(text).wrap());
        });
}
