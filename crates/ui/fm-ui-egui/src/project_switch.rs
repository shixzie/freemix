//! File ▸ Project switch: controlled live project reload, autosave restore,
//! and open of another host bundle (RC-012, Protocol 2.191).
//!
//! The dialog stages one [`StudioIntent::ProjectSwitch`] per action; the
//! daemon answers with the target identity and shuts down cleanly, and the
//! supervised Studio runtime restarts it on that bundle before resyncing.
//! Every operation requires `edit_project`.

use egui::{Button, RichText, TextEdit, Ui};
#[cfg(test)]
use fm_protocol::ProjectSwitchKind;
#[cfg(test)]
use fm_protocol::ProjectSwitchOperation;
pub(crate) use fm_ui_model::project_switch_workflow::{
    DEFAULT_BUNDLE_PATH, ProjectSwitchWindow, SwitchKind,
};
use fm_ui_model::project_switch_workflow::{action_availability, kind_message};

use crate::gating::Hint;
use crate::l10n::{self, Arg, Msg};
use crate::theme::{Tone, muted_color};
use crate::{StudioIntent, StudioShell, StudioUiState};

const DIALOG_WIDTH: f32 = 640.0;

impl StudioShell {
    pub(crate) fn draw_project_switch_window(
        &mut self,
        context: &egui::Context,
        state: &StudioUiState,
        intents: &mut Vec<StudioIntent>,
    ) {
        if !self.project_switch.open {
            return;
        }
        let l = self.locale;
        let close = crate::menu::help_modal(
            context,
            "studio-project-switch",
            l.text(Msg::ProjectSwitchTitle),
            DIALOG_WIDTH,
            |ui| draw_contents(ui, &mut self.project_switch, state, intents),
        );
        if close {
            self.project_switch.close();
        }
    }
}

fn draw_operation(
    ui: &mut Ui,
    kind: SwitchKind,
    target: Option<&str>,
    enabled: bool,
    reason: &str,
    intents: &mut Vec<StudioIntent>,
) {
    let l = l10n::locale(ui.ctx());
    ui.label(
        RichText::new(l.text(kind.heading()))
            .size(crate::theme::legible(12.5))
            .strong(),
    );
    ui.label(
        RichText::new(l.text(kind.description()))
            .size(crate::theme::legible(11.0))
            .color(muted_color()),
    );
    let open_enabled = enabled && target.is_none_or(|path| !path.trim().is_empty());
    let open_reason = if target.is_some_and(|path| path.trim().is_empty()) {
        Msg::ReasonProjectSwitchNeedPath.en()
    } else {
        reason
    };
    if ui
        .add_enabled(open_enabled, Button::new(l.text(kind.action())))
        .hint(l.text(kind.hover()), open_reason)
        .clicked()
    {
        intents.push(StudioIntent::ProjectSwitch {
            operation: kind.operation(target.unwrap_or_default()),
        });
    }
}

#[allow(clippy::too_many_lines)] // three operation sections and outcome/error states
fn draw_contents(
    ui: &mut Ui,
    window: &mut ProjectSwitchWindow,
    state: &StudioUiState,
    intents: &mut Vec<StudioIntent>,
) {
    let l = l10n::locale(ui.ctx());
    ui.spacing_mut().interact_size.y = 24.0;
    ui.label(
        RichText::new(l.text(Msg::ProjectSwitchIntro))
            .size(crate::theme::legible(11.0))
            .color(muted_color()),
    );
    ui.add_space(6.0);
    if let Some(error) = &state.project_switch_error {
        ui.label(
            RichText::new(error)
                .size(crate::theme::legible(11.0))
                .color(Tone::Fault.color()),
        );
        ui.add_space(4.0);
    }
    if state.project_switch_pending {
        ui.label(
            RichText::new(l.text(Msg::ProjectSwitchPending))
                .size(crate::theme::legible(11.0))
                .color(muted_color()),
        );
        ui.add_space(4.0);
    }
    if let Some(response) = &state.project_switch {
        let operation = l.text(kind_message(response.kind));
        ui.label(
            RichText::new(l.format(
                Msg::ProjectSwitchResult,
                &[
                    ("operation", Arg::Str(operation)),
                    ("bundle", Arg::Str(&response.target_bundle)),
                    ("project_id", Arg::Str(&response.target_identity.project_id)),
                    ("revision", Arg::Plain(response.target_revision)),
                ],
            ))
            .size(crate::theme::legible(11.0)),
        );
        ui.label(
            RichText::new(l.format(
                Msg::ProjectSwitchIdentity,
                &[
                    ("engine_id", Arg::Str(&response.target_identity.engine_id)),
                    ("project_id", Arg::Str(&response.target_identity.project_id)),
                    (
                        "state_epoch",
                        Arg::Plain(response.target_identity.state_epoch),
                    ),
                    ("log_id", Arg::Str(&response.target_identity.log_id)),
                ],
            ))
            .size(crate::theme::legible(10.5))
            .color(muted_color()),
        );
    } else if state.project_switch_error.is_none() && !state.project_switch_pending {
        ui.label(
            RichText::new(l.text(Msg::ProjectSwitchIdle))
                .size(crate::theme::legible(11.0))
                .color(muted_color()),
        );
    }
    ui.add_space(8.0);

    let (enabled, reason) =
        action_availability(state.control_gate(), state.project_switch_pending, None);

    draw_operation(ui, SwitchKind::Reload, None, enabled, reason, intents);
    ui.separator();
    draw_operation(ui, SwitchKind::Restore, None, enabled, reason, intents);
    ui.separator();

    let l = l10n::locale(ui.ctx());
    let open_kind = SwitchKind::Open;
    ui.label(
        RichText::new(l.text(open_kind.heading()))
            .size(crate::theme::legible(12.5))
            .strong(),
    );
    ui.label(
        RichText::new(l.text(open_kind.description()))
            .size(crate::theme::legible(11.0))
            .color(muted_color()),
    );
    ui.label(
        RichText::new(l.text(Msg::ProjectSwitchBundleLabel)).size(crate::theme::legible(11.0)),
    );
    ui.add(
        TextEdit::singleline(&mut window.bundle)
            .desired_width(f32::INFINITY)
            .hint_text(DEFAULT_BUNDLE_PATH),
    )
    .on_hover_text(l.text(Msg::ProjectSwitchBundleFieldHover));
    let (open_enabled, open_reason) = action_availability(
        state.control_gate(),
        state.project_switch_pending,
        Some(&window.bundle),
    );
    if ui
        .add_enabled(open_enabled, Button::new(l.text(open_kind.action())))
        .hint(l.text(open_kind.hover()), open_reason)
        .clicked()
    {
        intents.push(StudioIntent::ProjectSwitch {
            operation: window.operation(open_kind),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_actions_build_each_operation_and_trim_the_open_path() {
        assert_eq!(
            SwitchKind::Reload.operation(" /tmp/ignored.freemix "),
            ProjectSwitchOperation::Reload
        );
        assert_eq!(
            SwitchKind::Restore.operation(" /tmp/ignored.freemix "),
            ProjectSwitchOperation::Restore
        );
        assert_eq!(
            SwitchKind::Open.operation(" /tmp/next.freemix "),
            ProjectSwitchOperation::Open {
                bundle: "/tmp/next.freemix".into(),
            }
        );
        assert_eq!(
            kind_message(ProjectSwitchKind::Reload),
            Msg::ProjectSwitchKindReload
        );
        assert_eq!(
            kind_message(ProjectSwitchKind::Restore),
            Msg::ProjectSwitchKindRestore
        );
        assert_eq!(
            kind_message(ProjectSwitchKind::Open),
            Msg::ProjectSwitchKindOpen
        );
    }

    #[test]
    fn the_dialog_opens_closed_with_an_empty_bundle() {
        let mut window = ProjectSwitchWindow::default();
        assert!(!window.open);
        assert!(window.bundle.is_empty());
        window.open();
        assert!(window.open);
    }
}
