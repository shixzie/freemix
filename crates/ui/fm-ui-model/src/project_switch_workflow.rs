//! Controlled live project switch dialog state and operation resolution
//! (RC-012, Protocol 2.191).
//!
//! The dialog stages one `ProjectSwitchOperation` per action; reload and
//! restore take no path, while open trims the explicit daemon-host bundle
//! path. Every operation requires the project-edit permission.

use fm_protocol::{ProjectSwitchKind, ProjectSwitchOperation};

use crate::Refusal;
use crate::i18n::Msg;
use crate::input_workflow::InputGate;
use crate::switching::{ControlGate, ControlPermission};

/// Placeholder bundle path shown in the Open field.
pub const DEFAULT_BUNDLE_PATH: &str = "/absolute/daemon-host/show.freemix";

/// The controlled project-switch action a dialog section performs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SwitchKind {
    #[default]
    Reload,
    Restore,
    Open,
}

impl SwitchKind {
    /// The section heading.
    #[must_use]
    pub const fn heading(self) -> Msg {
        match self {
            Self::Reload => Msg::ProjectSwitchReloadHeading,
            Self::Restore => Msg::ProjectSwitchRestoreHeading,
            Self::Open => Msg::ProjectSwitchOpenHeading,
        }
    }

    /// The section description.
    #[must_use]
    pub const fn description(self) -> Msg {
        match self {
            Self::Reload => Msg::ProjectSwitchReloadDesc,
            Self::Restore => Msg::ProjectSwitchRestoreDesc,
            Self::Open => Msg::ProjectSwitchOpenDesc,
        }
    }

    /// The action button's hover explanation.
    #[must_use]
    pub const fn hover(self) -> Msg {
        match self {
            Self::Reload => Msg::ProjectSwitchReloadHover,
            Self::Restore => Msg::ProjectSwitchRestoreHover,
            Self::Open => Msg::ProjectSwitchOpenHover,
        }
    }

    /// The action button's label.
    #[must_use]
    pub const fn action(self) -> Msg {
        match self {
            Self::Reload => Msg::ProjectSwitchReloadAction,
            Self::Restore => Msg::ProjectSwitchRestoreAction,
            Self::Open => Msg::ProjectSwitchOpenAction,
        }
    }

    /// Builds the protocol operation; only Open carries the trimmed bundle.
    #[must_use]
    pub fn operation(self, bundle: &str) -> ProjectSwitchOperation {
        match self {
            Self::Reload => ProjectSwitchOperation::Reload,
            Self::Restore => ProjectSwitchOperation::Restore,
            Self::Open => ProjectSwitchOperation::Open {
                bundle: bundle.trim().to_owned(),
            },
        }
    }
}

/// The open project-switch dialog and the bundle typed for Open.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProjectSwitchWindow {
    pub open: bool,
    pub bundle: String,
}

impl ProjectSwitchWindow {
    /// Opens the dialog.
    pub const fn open(&mut self) {
        self.open = true;
    }

    /// Closes the dialog.
    pub const fn close(&mut self) {
        self.open = false;
    }

    /// Builds `kind`'s operation using this window's typed bundle path.
    #[must_use]
    pub fn operation(&self, kind: SwitchKind) -> ProjectSwitchOperation {
        kind.operation(&self.bundle)
    }
}

/// The label for a project-switch response kind.
#[must_use]
pub const fn kind_message(kind: ProjectSwitchKind) -> Msg {
    match kind {
        ProjectSwitchKind::Reload => Msg::ProjectSwitchKindReload,
        ProjectSwitchKind::Restore => Msg::ProjectSwitchKindRestore,
        ProjectSwitchKind::Open => Msg::ProjectSwitchKindOpen,
    }
}

/// Whether an action is enabled and the reason shown when it is not.
/// `bundle` is `None` for reload/restore and `Some` for Open, where blank
/// input needs a path.
#[must_use]
pub fn action_availability(
    gate: ControlGate,
    pending: bool,
    bundle: Option<&str>,
) -> (bool, &'static str) {
    let edit_refusal =
        InputGate::from_control(gate).permission_refusal(ControlPermission::EditProject);
    let reason = if pending {
        Msg::ReasonProjectSwitchPending.en()
    } else if bundle.is_some_and(|path| path.trim().is_empty()) {
        Msg::ReasonProjectSwitchNeedPath.en()
    } else {
        edit_refusal.map_or(Msg::ReasonStateDisallows.en(), Refusal::english)
    };
    let enabled =
        edit_refusal.is_none() && !pending && bundle.is_none_or(|path| !path.trim().is_empty());
    (enabled, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> ControlGate {
        ControlGate::new(
            crate::StudioConnectionStatus::Ready,
            true,
            crate::SessionPermissions::all(),
        )
    }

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
        assert_eq!(
            SwitchKind::Reload.heading(),
            Msg::ProjectSwitchReloadHeading
        );
        assert_eq!(
            SwitchKind::Restore.action(),
            Msg::ProjectSwitchRestoreAction
        );
        assert_eq!(SwitchKind::Open.hover(), Msg::ProjectSwitchOpenHover);
    }

    #[test]
    fn dialog_opens_closed_and_gates_actions_on_permission_pending_and_path() {
        let mut window = ProjectSwitchWindow::default();
        assert!(!window.open);
        assert!(window.bundle.is_empty());
        window.open();
        assert!(window.open);
        window.bundle = " /tmp/next.freemix ".into();
        assert_eq!(
            window.operation(SwitchKind::Open),
            ProjectSwitchOperation::Open {
                bundle: "/tmp/next.freemix".into(),
            }
        );
        window.close();
        assert!(!window.open);

        assert_eq!(
            action_availability(ready(), false, None),
            (true, Msg::ReasonStateDisallows.en())
        );
        assert_eq!(
            action_availability(ready(), false, Some(" /tmp/a ")),
            (true, Msg::ReasonStateDisallows.en())
        );
        assert_eq!(
            action_availability(ready(), false, Some("   ")),
            (false, Msg::ReasonProjectSwitchNeedPath.en())
        );
        assert_eq!(
            action_availability(ready(), true, Some("/tmp/a")),
            (false, Msg::ReasonProjectSwitchPending.en())
        );
        let disabled = ControlGate::new(
            crate::StudioConnectionStatus::Ready,
            true,
            crate::SessionPermissions::none(),
        );
        assert_eq!(
            action_availability(disabled, false, None),
            (
                false,
                Refusal::PermissionDenied(ControlPermission::EditProject).english()
            )
        );
    }
}
