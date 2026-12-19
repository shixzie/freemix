//! Remote project-bundle operation forms and dialog state (RC-012,
//! Protocol 2.190).
//!
//! Each form edits explicit daemon-host paths and builds one
//! [`ProjectBundleOperation`] from the trimmed fields. The dialog state and
//! edit-permission classification live here so any shell submits identical
//! requests.

use fm_protocol::ProjectBundleOperation;

use crate::i18n::Msg;

/// Default recent-projects capacity shown in the add form.
pub const DEFAULT_RECENT_CAPACITY: u32 = 20;

/// The remote bundle operation a form performs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BundleKind {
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
    /// The form's heading.
    #[must_use]
    pub const fn title(self) -> Msg {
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

    /// Whether the operation always requires the project-edit permission.
    #[must_use]
    pub const fn needs_edit(self) -> bool {
        !matches!(self, Self::Relink | Self::RecentList)
    }
}

/// The open remote-bundle operation dialog and its edited fields.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundleOpsWindow {
    pub open: bool,
    pub kind: BundleKind,
    pub source: String,
    pub destination: String,
    pub target: String,
    pub name: String,
    pub search: String,
    pub capacity: u32,
    pub apply: bool,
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
    /// Opens the dialog on `kind`.
    pub fn open(&mut self, kind: BundleKind) {
        self.kind = kind;
        self.open = true;
    }

    /// Closes the dialog.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Whether the current form requires the project-edit permission: the
    /// operation itself, or applying a relink.
    #[must_use]
    pub const fn requires_edit(&self) -> bool {
        self.kind.needs_edit() || matches!(self.kind, BundleKind::Relink) && self.apply
    }

    /// Builds the protocol operation from the trimmed fields.
    #[must_use]
    pub fn operation(&self) -> ProjectBundleOperation {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_classify_and_open_the_window() {
        let mut window = BundleOpsWindow::default();
        assert!(!window.open);
        assert_eq!(window.kind, BundleKind::RecentList);
        assert_eq!(window.capacity, DEFAULT_RECENT_CAPACITY);
        assert!(!window.kind.needs_edit());
        assert!(BundleKind::Export.needs_edit());
        assert!(BundleKind::Append.needs_edit());
        assert!(BundleKind::RecentList.title().en().contains("recent"));
        window.open(BundleKind::Relink);
        assert!(window.open);
        assert_eq!(window.kind, BundleKind::Relink);
        assert!(!window.requires_edit());
        window.apply = true;
        assert!(window.requires_edit());
        window.close();
        assert!(!window.open);
    }

    #[test]
    fn operations_trim_fields_and_split_relink_search() {
        let mut window = BundleOpsWindow {
            source: " /srv/show.freemix ".into(),
            destination: " /backup/show.freemix ".into(),
            target: " /srv/other.freemix ".into(),
            name: " Copy ".into(),
            search: " /assets/a \n\n /assets/b ;  ; /assets/c ".into(),
            capacity: 7,
            apply: true,
            ..BundleOpsWindow::default()
        };
        window.kind = BundleKind::Export;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::Export {
                source: "/srv/show.freemix".into(),
                destination: "/backup/show.freemix".into(),
            }
        );
        window.kind = BundleKind::Template;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::Template {
                template: "/srv/show.freemix".into(),
                destination: "/backup/show.freemix".into(),
                name: "Copy".into(),
            }
        );
        window.kind = BundleKind::Append;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::Append {
                target: "/srv/other.freemix".into(),
                source: "/srv/show.freemix".into(),
            }
        );
        window.kind = BundleKind::Relink;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::Relink {
                path: "/srv/other.freemix".into(),
                search: vec!["/assets/a".into(), "/assets/b".into(), "/assets/c".into()],
                apply: true,
            }
        );
        window.kind = BundleKind::RecentList;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::RecentList {
                file: "/srv/other.freemix".into(),
            }
        );
        window.kind = BundleKind::RecentAdd;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::RecentAdd {
                file: "/srv/other.freemix".into(),
                project: "/srv/show.freemix".into(),
                capacity: 7,
            }
        );
        window.kind = BundleKind::RecentRemove;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::RecentRemove {
                file: "/srv/other.freemix".into(),
                project: "/srv/show.freemix".into(),
            }
        );
        window.kind = BundleKind::RecentPrune;
        assert_eq!(
            window.operation(),
            ProjectBundleOperation::RecentPrune {
                file: "/srv/other.freemix".into(),
            }
        );
    }
}
