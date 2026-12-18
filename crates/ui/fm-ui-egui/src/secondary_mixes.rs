//! Output ▸ Secondary mixes… (IN-023, Protocol 2.158/2.159).
//!
//! The project configures up to fifteen secondary mixes beside Main. Each
//! has a Preview/Program or output-only mode and a Program source, plus a
//! Preview source when it keeps one; sources name an input or another mix.
//! Configured mixes take live cuts and timed transitions, and the daemon
//! reports each mix's live Program/Preview and transition progress in every
//! snapshot. Save, Clear, cut, and transition are ordinary protocol
//! commands: the first two are padlocked project edits, the latter live
//! operations.

use egui::{ComboBox, RichText, TextEdit};
use fm_protocol::{AutoTransitionKind, WireMixNumber, WireSecondaryMixMode};
use fm_ui_model::secondary_mix_workflow::{
    SecondaryMixDraft, live_text, mode_text, selected_tbar_mix, source_text,
};

use crate::gating::{Capability, Hint, unavailable_reason};
use crate::l10n::Msg;
use crate::theme::{AMBER, section_label};
use crate::{ControlPermission, StudioIntent, StudioShell, StudioUiState};

/// The Secondary mixes dialog's open state and unsaved form.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SecondaryMixesDialog {
    pub(crate) open: bool,
    pub(crate) draft: SecondaryMixDraft,
    pub(crate) error: Option<String>,
    /// The mix the manual T-bar controls act on.
    pub(crate) tbar_mix: Option<WireMixNumber>,
    pub(crate) tbar_kind: AutoTransitionKind,
    pub(crate) tbar_position: u16,
}

impl Default for SecondaryMixesDialog {
    fn default() -> Self {
        Self {
            open: false,
            draft: SecondaryMixDraft::default(),
            error: None,
            tbar_mix: None,
            tbar_kind: AutoTransitionKind::Fade,
            tbar_position: 0,
        }
    }
}

impl StudioShell {
    /// Opens the Secondary mixes dialog.
    pub(crate) fn open_secondary_mixes(&mut self, state: &StudioUiState) {
        self.secondary_mixes.open = true;
        // Start the form on the first two inputs when it has never been
        // filled in.
        if self.secondary_mixes.draft.program.is_empty()
            && let Some(view) = state.view.as_ref()
        {
            self.secondary_mixes
                .draft
                .fill_defaults_from_inputs(&view.inputs);
        }
    }

    /// Draws the Secondary mixes dialog when open.
    #[allow(clippy::too_many_lines)] // one dialog: live rows and one form
    pub(crate) fn draw_secondary_mixes_window(
        &mut self,
        context: &egui::Context,
        state: &StudioUiState,
        intents: &mut Vec<StudioIntent>,
    ) {
        if !self.secondary_mixes.open {
            return;
        }
        let l = self.locale;
        let frames = self.transition_duration_frames;
        let gate = state.control_gate();
        let transition_enabled = gate.transition_available();
        let edit_enabled = gate
            .control_refusal(ControlPermission::EditProject)
            .is_none();
        let transition_reason = unavailable_reason(state, Capability::Transition);
        let edit_reason = unavailable_reason(state, Capability::EditProject);
        let mut open = self.secondary_mixes.open;
        egui::Window::new(l.text(Msg::SecondaryMixesTitle))
            .open(&mut open)
            .resizable(false)
            .default_width(560.0)
            .show(context, |ui| {
                let view = state.view.as_ref();
                let mixes = view.map_or(&[][..], |view| view.secondary_mixes.as_slice());
                if mixes.is_empty() {
                    ui.label(l.text(Msg::SecondaryMixesNone));
                }
                for config in mixes {
                    let live = view.and_then(|view| {
                        view.secondary_mix_states
                            .iter()
                            .find(|state| state.number == config.number)
                    });
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Mix {} — {}",
                                config.number.number(),
                                config.name
                            ))
                            .strong(),
                        );
                        ui.label(mode_text(l, config.mode));
                        ui.label(format!(
                            "P {} · {}",
                            source_text(config.program),
                            config.preview.map_or_else(|| "-".to_owned(), source_text)
                        ));
                        if let Some(live) = live {
                            ui.label(live_text(live));
                        }
                    });
                    ui.horizontal(|ui| {
                        let cut = ui
                            .add_enabled(
                                transition_enabled,
                                egui::Button::new(l.text(Msg::SecondaryMixCut)),
                            )
                            .hint(l.text(Msg::SecondaryMixCutHover), transition_reason);
                        if cut.clicked() {
                            intents.push(StudioIntent::SecondaryMixCut {
                                number: config.number,
                            });
                        }
                        let fade = ui
                            .add_enabled(
                                transition_enabled,
                                egui::Button::new(l.text(Msg::SecondaryMixFade)),
                            )
                            .hint(l.text(Msg::SecondaryMixFadeHover), transition_reason);
                        if fade.clicked() {
                            intents.push(StudioIntent::SecondaryMixTransition {
                                number: config.number,
                                kind: AutoTransitionKind::Fade,
                                duration_frames: frames,
                            });
                        }
                        let to_black = ui
                            .add_enabled(
                                transition_enabled,
                                egui::Button::new(l.text(Msg::SecondaryMixFadeBlack)),
                            )
                            .hint(l.text(Msg::SecondaryMixFadeBlackHover), transition_reason);
                        if to_black.clicked() {
                            intents.push(StudioIntent::SecondaryMixFadeToBlack {
                                number: config.number,
                                active: true,
                                duration_frames: frames,
                            });
                        }
                        let to_live = ui
                            .add_enabled(
                                transition_enabled,
                                egui::Button::new(l.text(Msg::SecondaryMixFadeLive)),
                            )
                            .hint(l.text(Msg::SecondaryMixFadeLiveHover), transition_reason);
                        if to_live.clicked() {
                            intents.push(StudioIntent::SecondaryMixFadeToBlack {
                                number: config.number,
                                active: false,
                                duration_frames: frames,
                            });
                        }
                        let edit = ui.button(l.text(Msg::SecondaryMixEdit));
                        if edit.clicked() {
                            self.secondary_mixes.draft = SecondaryMixDraft::from_config(config);
                            self.secondary_mixes.error = None;
                        }
                        let remove = ui
                            .add_enabled(
                                edit_enabled,
                                egui::Button::new(l.text(Msg::SecondaryMixRemove)),
                            )
                            .hint(l.text(Msg::SecondaryMixRemoveHover), edit_reason);
                        if remove.clicked() {
                            intents.push(StudioIntent::ClearSecondaryMix {
                                number: config.number,
                            });
                        }
                    });
                    ui.separator();
                }

                ui.label(section_label(l.text(Msg::SecondaryMixForm)));
                let draft = &mut self.secondary_mixes.draft;
                ui.horizontal(|ui| {
                    ui.label(l.text(Msg::SecondaryMixNumber));
                    ui.add(egui::DragValue::new(&mut draft.number).range(2..=16))
                        .on_hover_text(l.text(Msg::SecondaryMixNumberHover));
                    ui.label(l.text(Msg::SecondaryMixName));
                    ui.add(TextEdit::singleline(&mut draft.name).desired_width(180.0))
                        .on_hover_text(l.text(Msg::SecondaryMixNameHover));
                });
                ComboBox::from_label(l.text(Msg::SecondaryMixMode))
                    .selected_text(mode_text(l, draft.mode))
                    .show_ui(ui, |ui| {
                        for mode in [
                            WireSecondaryMixMode::PreviewProgram,
                            WireSecondaryMixMode::OutputOnly,
                        ] {
                            ui.selectable_value(&mut draft.mode, mode, mode_text(l, mode));
                        }
                    });
                ui.horizontal(|ui| {
                    ui.label(l.text(Msg::SecondaryMixProgram));
                    ui.add(TextEdit::singleline(&mut draft.program).desired_width(140.0))
                        .on_hover_text(l.text(Msg::SecondaryMixSourceHover));
                    ui.label(l.text(Msg::SecondaryMixPreview));
                    ui.add_enabled(
                        draft.mode == WireSecondaryMixMode::PreviewProgram,
                        TextEdit::singleline(&mut draft.preview).desired_width(140.0),
                    )
                    .on_hover_text(l.text(Msg::SecondaryMixSourceHover));
                });
                ui.horizontal(|ui| {
                    let save = ui
                        .add_enabled(
                            edit_enabled,
                            egui::Button::new(l.text(Msg::SecondaryMixSave)),
                        )
                        .hint(l.text(Msg::SecondaryMixSaveHover), edit_reason);
                    if save.clicked() {
                        match draft.config() {
                            Ok(config) => {
                                self.secondary_mixes.error = None;
                                intents.push(StudioIntent::SetSecondaryMix {
                                    config: Box::new(config),
                                });
                            }
                            Err(error) => self.secondary_mixes.error = Some(error.to_owned()),
                        }
                    }
                    if !edit_enabled {
                        ui.label(RichText::new(l.text(Msg::SecondaryMixEditLocked)).small());
                    }
                });
                ui.separator();
                ui.label(section_label(l.text(Msg::SecondaryMixTBar)));
                let dialog = &mut self.secondary_mixes;
                dialog.tbar_mix = selected_tbar_mix(dialog.tbar_mix, mixes);
                ui.horizontal(|ui| {
                    ComboBox::from_label(l.text(Msg::SecondaryMixTBarMix))
                        .selected_text(
                            dialog
                                .tbar_mix
                                .map_or_else(|| "-".to_owned(), |mix| mix.number().to_string()),
                        )
                        .show_ui(ui, |ui| {
                            for config in mixes {
                                ui.selectable_value(
                                    &mut dialog.tbar_mix,
                                    Some(config.number),
                                    format!("{} — {}", config.number.number(), config.name),
                                );
                            }
                        });
                    ComboBox::from_label(l.text(Msg::SecondaryMixTBarKind))
                        .selected_text(dialog.tbar_kind.token())
                        .show_ui(ui, |ui| {
                            for kind in AutoTransitionKind::ALL {
                                ui.selectable_value(&mut dialog.tbar_kind, kind, kind.token());
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label(l.text(Msg::SecondaryMixTBarPosition));
                    ui.add(egui::DragValue::new(&mut dialog.tbar_position).range(0..=10_000))
                        .on_hover_text(l.text(Msg::SecondaryMixTBarPositionHover));
                });
                let target = dialog.tbar_mix;
                let tbar_enabled = transition_enabled && target.is_some();
                ui.horizontal(|ui| {
                    let start = ui
                        .add_enabled(
                            tbar_enabled,
                            egui::Button::new(l.text(Msg::SecondaryMixTBarStart)),
                        )
                        .hint(l.text(Msg::SecondaryMixTBarStartHover), transition_reason);
                    if start.clicked()
                        && let Some(number) = target
                    {
                        intents.push(StudioIntent::SecondaryMixTBarStart {
                            number,
                            kind: dialog.tbar_kind,
                        });
                    }
                    let set = ui
                        .add_enabled(
                            tbar_enabled,
                            egui::Button::new(l.text(Msg::SecondaryMixTBarSet)),
                        )
                        .hint(l.text(Msg::SecondaryMixTBarSetHover), transition_reason);
                    if set.clicked()
                        && let Some(number) = target
                        && let Some(position) =
                            fm_protocol::ManualTransitionPosition::new(dialog.tbar_position)
                    {
                        intents.push(StudioIntent::SecondaryMixTBarPosition { number, position });
                    }
                    let commit = ui
                        .add_enabled(
                            tbar_enabled,
                            egui::Button::new(l.text(Msg::SecondaryMixTBarCommit)),
                        )
                        .hint(l.text(Msg::SecondaryMixTBarCommitHover), transition_reason);
                    if commit.clicked()
                        && let Some(number) = target
                    {
                        intents.push(StudioIntent::SecondaryMixTBarCommit { number });
                    }
                    let cancel = ui
                        .add_enabled(
                            tbar_enabled,
                            egui::Button::new(l.text(Msg::SecondaryMixTBarCancel)),
                        )
                        .hint(l.text(Msg::SecondaryMixTBarCancelHover), transition_reason);
                    if cancel.clicked()
                        && let Some(number) = target
                    {
                        intents.push(StudioIntent::SecondaryMixTBarCancel { number });
                    }
                });
                if let Some(error) = &self.secondary_mixes.error {
                    ui.label(RichText::new(error).color(AMBER));
                }
            });
        self.secondary_mixes.open = open;
    }
}
