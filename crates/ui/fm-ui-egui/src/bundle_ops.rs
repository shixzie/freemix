//! File ▸ Project bundles: remote host-side bundle operations (RC-012,
//! Protocol 2.190).
//!
//! Each dialog form edits explicit daemon-host paths and sends one
//! [`StudioIntent::ProjectBundle`] through the worker; the daemon answers with
//! a typed outcome or refusal. Write operations require `edit_project`, while
//! a relink preview and recent listing work with `view_status`.

use egui::{Button, RichText, TextEdit, Ui};
use fm_protocol::{
    MAX_PROJECT_BUNDLE_RECENT_CAPACITY, ProjectBundleOperation, ProjectBundleOutcome,
    ProjectBundleRecentState,
};
use fm_ui_model::{ControlPermission, InputGate, Refusal};

use crate::gating::Hint;
use crate::l10n::{self, Arg, Msg};
use crate::theme::{Tone, muted_color};
use crate::{StudioIntent, StudioShell, StudioUiState};

const DIALOG_WIDTH: f32 = 720.0;
/// Default recent-projects capacity shown in the add form.
const DEFAULT_RECENT_CAPACITY: u32 = 20;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum BundleKind {
    Export,
    Template,
    Append,
    Relink,
    #[default]
    RecentList,
    RecentAdd,
    RecentRemove,
    RecentPrune,
}

impl BundleKind {
    pub(crate) const fn title(self) -> Msg {
        match self {
            Self::Export => Msg::BundleOpsExport,
            Self::Template => Msg::BundleOpsTemplate,
            Self::Append => Msg::BundleOpsAppend,
            Self::Relink => Msg::BundleOpsRelink,
            Self::RecentList => Msg::BundleOpsRecentList,
            Self::RecentAdd => Msg::BundleOpsRecentAdd,
            Self::RecentRemove => Msg::BundleOpsRecentRemove,
            Self::RecentPrune => Msg::BundleOpsRecentPrune,
        }
    }

    const fn needs_edit(self) -> bool {
        !matches!(self, Self::Relink | Self::RecentList)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BundleOpsWindow {
    pub(crate) open: bool,
    pub(crate) kind: BundleKind,
    source: String,
    destination: String,
    target: String,
    name: String,
    search: String,
    capacity: u32,
    apply: bool,
}

impl Default for BundleOpsWindow {
    fn default() -> Self {
        Self {
            open: false,
            kind: BundleKind::default(),
            source: String::new(),
            destination: String::new(),
            target: String::new(),
            name: String::new(),
            search: String::new(),
            capacity: DEFAULT_RECENT_CAPACITY,
            apply: false,
        }
    }
}

impl BundleOpsWindow {
    pub(crate) fn open(&mut self, kind: BundleKind) {
        self.kind = kind;
        self.open = true;
    }

    fn operation(&self) -> ProjectBundleOperation {
        let source = self.source.trim().to_owned();
        let destination = self.destination.trim().to_owned();
        let target = self.target.trim().to_owned();
        match self.kind {
            BundleKind::Export => ProjectBundleOperation::Export {
                source,
                destination,
            },
            BundleKind::Template => ProjectBundleOperation::Template {
                template: source,
                destination,
                name: self.name.trim().to_owned(),
            },
            BundleKind::Append => ProjectBundleOperation::Append { target, source },
            BundleKind::Relink => ProjectBundleOperation::Relink {
                path: target,
                search: self
                    .search
                    .split(['\n', ';'])
                    .map(str::trim)
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_owned)
                    .collect(),
                apply: self.apply,
            },
            BundleKind::RecentList => ProjectBundleOperation::RecentList { file: target },
            BundleKind::RecentAdd => ProjectBundleOperation::RecentAdd {
                file: target,
                project: source,
                capacity: self.capacity,
            },
            BundleKind::RecentRemove => ProjectBundleOperation::RecentRemove {
                file: target,
                project: source,
            },
            BundleKind::RecentPrune => ProjectBundleOperation::RecentPrune { file: target },
        }
    }
}

impl StudioShell {
    pub(crate) fn draw_bundle_ops_window(
        &mut self,
        context: &egui::Context,
        state: &StudioUiState,
        intents: &mut Vec<StudioIntent>,
    ) {
        if !self.bundle_ops.open {
            return;
        }
        let l = self.locale;
        let close = crate::menu::help_modal(
            context,
            "studio-project-bundles",
            l.text(Msg::BundleOpsTitle),
            DIALOG_WIDTH,
            |ui| draw_contents(ui, &mut self.bundle_ops, state, intents),
        );
        if close {
            self.bundle_ops.open = false;
        }
    }
}

fn path_field(ui: &mut Ui, label: &str, value: &mut String) {
    let l = l10n::locale(ui.ctx());
    ui.label(RichText::new(label).size(crate::theme::legible(11.0)));
    ui.add(
        TextEdit::singleline(value)
            .desired_width(f32::INFINITY)
            .hint_text("/absolute/daemon/host/path"),
    )
    .on_hover_text(l.text(Msg::BundleOpsFieldHover));
}

#[allow(clippy::too_many_lines)]
fn draw_contents(
    ui: &mut Ui,
    window: &mut BundleOpsWindow,
    state: &StudioUiState,
    intents: &mut Vec<StudioIntent>,
) {
    let l = l10n::locale(ui.ctx());
    ui.spacing_mut().interact_size.y = 24.0;
    ui.label(
        RichText::new(l.text(Msg::BundleOpsIntro))
            .size(crate::theme::legible(11.0))
            .color(muted_color()),
    );
    ui.add_space(6.0);
    ui.label(
        RichText::new(l.text(window.kind.title()))
            .size(crate::theme::legible(13.0))
            .strong(),
    );
    ui.add_space(4.0);
    match window.kind {
        BundleKind::Export => {
            path_field(ui, l.text(Msg::BundleOpsPathSource), &mut window.source);
            path_field(
                ui,
                l.text(Msg::BundleOpsPathDestination),
                &mut window.destination,
            );
        }
        BundleKind::Template => {
            path_field(ui, l.text(Msg::BundleOpsPathTemplate), &mut window.source);
            path_field(
                ui,
                l.text(Msg::BundleOpsPathDestination),
                &mut window.destination,
            );
            ui.label(RichText::new(l.text(Msg::BundleOpsName)).size(crate::theme::legible(11.0)));
            ui.add(TextEdit::singleline(&mut window.name).desired_width(f32::INFINITY))
                .on_hover_text(l.text(Msg::BundleOpsFieldHover));
        }
        BundleKind::Append => {
            path_field(ui, l.text(Msg::BundleOpsPathTarget), &mut window.target);
            path_field(ui, l.text(Msg::BundleOpsPathSource), &mut window.source);
        }
        BundleKind::Relink => {
            path_field(ui, l.text(Msg::BundleOpsPathProject), &mut window.target);
            ui.label(
                RichText::new(l.text(Msg::BundleOpsPathSearch)).size(crate::theme::legible(11.0)),
            );
            ui.add(
                TextEdit::multiline(&mut window.search)
                    .desired_width(f32::INFINITY)
                    .desired_rows(3),
            )
            .on_hover_text(l.text(Msg::BundleOpsFieldHover));
            ui.checkbox(&mut window.apply, l.text(Msg::BundleOpsApply))
                .on_hover_text(l.text(Msg::BundleOpsFieldHover));
        }
        BundleKind::RecentList | BundleKind::RecentPrune => {
            path_field(ui, l.text(Msg::BundleOpsPathFile), &mut window.target);
        }
        BundleKind::RecentAdd => {
            path_field(ui, l.text(Msg::BundleOpsPathFile), &mut window.target);
            path_field(ui, l.text(Msg::BundleOpsPathProject), &mut window.source);
            ui.label(
                RichText::new(l.text(Msg::BundleOpsCapacity)).size(crate::theme::legible(11.0)),
            );
            ui.add(
                egui::DragValue::new(&mut window.capacity)
                    .range(1..=MAX_PROJECT_BUNDLE_RECENT_CAPACITY),
            )
            .on_hover_text(l.text(Msg::BundleOpsFieldHover));
        }
        BundleKind::RecentRemove => {
            path_field(ui, l.text(Msg::BundleOpsPathFile), &mut window.target);
            path_field(ui, l.text(Msg::BundleOpsPathProject), &mut window.source);
        }
    }
    ui.add_space(8.0);
    if let Some(error) = &state.project_bundle_error {
        ui.label(
            RichText::new(error)
                .size(crate::theme::legible(11.0))
                .color(Tone::Fault.color()),
        );
        ui.add_space(4.0);
    }
    if state.project_bundle_pending {
        ui.label(
            RichText::new(l.text(Msg::BundleOpsPending))
                .size(crate::theme::legible(11.0))
                .color(muted_color()),
        );
        ui.add_space(4.0);
    }
    draw_outcome(ui, state, l);
    ui.add_space(6.0);

    let needs_edit =
        window.kind.needs_edit() || (window.kind == BundleKind::Relink && window.apply);
    let gate = InputGate::from_control(state.control_gate());
    let edit_refusal = gate.permission_refusal(ControlPermission::EditProject);
    let permitted = if needs_edit {
        edit_refusal.is_none()
    } else {
        gate.session_refusal().is_none()
    };
    let enabled = permitted && !state.project_bundle_pending;
    let reason = if state.project_bundle_pending {
        l.text(Msg::BundleOpsPending)
    } else {
        edit_refusal.map_or(Msg::ReasonStateDisallows.en(), Refusal::english)
    };
    let action = l.text(window.kind.title());
    if ui
        .add_enabled(enabled, Button::new(l.text(Msg::BundleOpsRun)))
        .hint(action, reason)
        .clicked()
    {
        intents.push(StudioIntent::ProjectBundle {
            operation: window.operation(),
        });
    }
}

#[allow(clippy::too_many_lines)]
fn draw_outcome(ui: &mut Ui, state: &StudioUiState, l: l10n::Locale) {
    let Some(outcome) = &state.project_bundle_outcome else {
        ui.label(
            RichText::new(l.text(Msg::BundleOpsIdle))
                .size(crate::theme::legible(11.0))
                .color(muted_color()),
        );
        return;
    };
    match outcome {
        ProjectBundleOutcome::Exported {
            project_id,
            name,
            assets,
            bytes,
        } => {
            ui.label(
                RichText::new(l.format(
                    Msg::BundleOpsResultExported,
                    &[
                        ("name", Arg::Str(name)),
                        ("project_id", Arg::Str(project_id)),
                        ("assets", Arg::Count(u64::from(*assets))),
                        ("bytes", Arg::Count(*bytes)),
                    ],
                ))
                .size(crate::theme::legible(11.0)),
            );
        }
        ProjectBundleOutcome::Appended {
            inputs,
            scenes,
            audio_buses,
            outputs,
            stream_targets,
            assets,
            renamed,
            skipped,
        } => {
            ui.label(
                RichText::new(l.format(
                    Msg::BundleOpsResultAppended,
                    &[
                        ("inputs", Arg::Count(u64::from(*inputs))),
                        ("scenes", Arg::Count(u64::from(*scenes))),
                        ("audio_buses", Arg::Count(u64::from(*audio_buses))),
                        ("outputs", Arg::Count(u64::from(*outputs))),
                        ("stream_targets", Arg::Count(u64::from(*stream_targets))),
                        ("assets", Arg::Count(u64::from(*assets))),
                        ("renamed", Arg::Count(u64::from(*renamed))),
                        ("skipped", Arg::Count(u64::from(*skipped))),
                    ],
                ))
                .size(crate::theme::legible(11.0)),
            );
        }
        ProjectBundleOutcome::Relinked {
            resolved,
            unresolved,
            relinked,
            imported_bytes,
            applied,
        } => {
            let message = if *applied {
                l.format(
                    Msg::BundleOpsResultRelinkApplied,
                    &[
                        ("relinked", Arg::Count(u64::from(*relinked))),
                        ("unresolved", Arg::Count(u64::from(*unresolved))),
                        ("imported_bytes", Arg::Count(*imported_bytes)),
                    ],
                )
            } else {
                l.format(
                    Msg::BundleOpsResultRelinkPreview,
                    &[
                        ("resolved", Arg::Count(u64::from(*resolved))),
                        (
                            "total",
                            Arg::Count(u64::from(*resolved) + u64::from(*unresolved)),
                        ),
                    ],
                )
            };
            ui.label(RichText::new(message).size(crate::theme::legible(11.0)));
        }
        ProjectBundleOutcome::Recent {
            capacity,
            total,
            entries,
            removed_total,
            ..
        } => {
            ui.label(
                RichText::new(l.format(
                    Msg::BundleOpsResultRecent,
                    &[
                        ("total", Arg::Count(u64::from(*total))),
                        ("capacity", Arg::Count(u64::from(*capacity))),
                        ("removed", Arg::Count(u64::from(*removed_total))),
                    ],
                ))
                .size(crate::theme::legible(11.0)),
            );
            for entry in entries {
                let state_name = match entry.state {
                    ProjectBundleRecentState::Available => "available",
                    ProjectBundleRecentState::Missing => "missing",
                    ProjectBundleRecentState::NotABundle => "not-a-bundle",
                };
                ui.label(
                    RichText::new(l.format(
                        Msg::BundleOpsRecentEntry,
                        &[
                            ("path", Arg::Str(&entry.path)),
                            ("name", Arg::Str(&entry.name)),
                            ("status", Arg::Str(state_name)),
                        ],
                    ))
                    .size(crate::theme::legible(10.5)),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_form_builds_each_remote_operation() {
        let mut window = BundleOpsWindow::default();
        window.open(BundleKind::Relink);
        window.target = " /tmp/show.freemix ".into();
        window.search = " /tmp/a ;\n/tmp/b \n".into();
        window.apply = true;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::Relink {
                path: "/tmp/show.freemix".into(),
                search: vec!["/tmp/a".into(), "/tmp/b".into()],
                apply: true,
            }
        );
        window.open(BundleKind::RecentAdd);
        window.target = "/tmp/recent.json".into();
        window.source = "/tmp/show.freemix".into();
        window.capacity = 12;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::RecentAdd {
                file: "/tmp/recent.json".into(),
                project: "/tmp/show.freemix".into(),
                capacity: 12,
            }
        );
        window.open(BundleKind::Template);
        window.source = "/tmp/template.freemix".into();
        window.destination = "/tmp/new.freemix".into();
        window.name = " New Show ".into();
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::Template {
                template: "/tmp/template.freemix".into(),
                destination: "/tmp/new.freemix".into(),
                name: "New Show".into(),
            }
        );
        assert!(BundleKind::Export.needs_edit());
        assert!(!BundleKind::Relink.needs_edit());
        assert!(!BundleKind::RecentList.needs_edit());
    }
}
