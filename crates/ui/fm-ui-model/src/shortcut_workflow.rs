//! Toolkit-free user-shortcut intents and scoped-key presentation (RC-004).
//!
//! A studio shell edits and fires project shortcuts through these intents;
//! [`ShortcutIntent::command_payload`] maps each to its exact protocol
//! command. Selection binding of a fire's targets lives in
//! [`crate::selection`]; key answer scopes and their operator wording live
//! here so every shell names panels, pop-out windows and tool windows the
//! same way.

use fm_protocol::{
    CommandPayload, ShortcutSpec, ShortcutStatus, WireCueAction, WireInputId, WireInputTarget,
    WireShortcutAction, WireShortcutKey, WireTargetBindings,
};
use fm_types::InputId;

use crate::dock::{PanelId, ToolWindow};
use crate::i18n::{Arg, Locale, Msg};
use crate::shortcut_keys::key_text;

/// A project shortcut action. Studio maps each to one protocol command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShortcutIntent {
    /// Creates or replaces one shortcut (`shortcut_set`): an undoable
    /// project edit.
    Set {
        shortcut: u64,
        spec: Box<ShortcutSpec>,
    },
    /// Deletes one shortcut (`shortcut_remove`): an undoable project edit.
    Remove { shortcut: u64 },
    /// Fires one shortcut (`shortcut_fire`): an operator control. The
    /// console's selected input rides along in `targets` (RC-004), and an
    /// OSC control's value in `value` (RC-004 dynamic values).
    Fire {
        shortcut: u64,
        targets: WireTargetBindings,
        value: Option<fm_protocol::FireValue>,
    },
}

impl ShortcutIntent {
    /// The exact protocol payload for this shortcut intent.
    #[must_use]
    pub fn command_payload(self) -> CommandPayload {
        match self {
            Self::Set { shortcut, spec } => CommandPayload::SetShortcut {
                shortcut,
                spec,
                position: None,
            },
            Self::Remove { shortcut } => CommandPayload::RemoveShortcut { shortcut },
            Self::Fire {
                shortcut,
                targets,
                value,
            } => CommandPayload::FireShortcut {
                shortcut,
                targets,
                value,
            },
        }
    }
}

/// Where a scoped key answers: one console panel, that panel's pop-out
/// window, or one of the tool windows (Colour, Animation, Designer).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnswerScope {
    Panel(PanelId),
    Window(PanelId),
    Tool(ToolWindow),
}

impl AnswerScope {
    /// Every scope the editor offers: each panel, then each panel's
    /// window, then each tool window.
    pub fn all() -> impl Iterator<Item = Self> {
        PanelId::ALL
            .into_iter()
            .map(Self::Panel)
            .chain(PanelId::ALL.into_iter().map(Self::Window))
            .chain(ToolWindow::ALL.into_iter().map(Self::Tool))
    }

    /// The scope a key's `scope` names.
    #[must_use]
    pub fn of(scope: &str) -> Option<Self> {
        match scope.strip_suffix(fm_protocol::SHORTCUT_WINDOW_SUFFIX) {
            Some(window) => PanelId::from_key(window).map(Self::Window).or_else(|| {
                ToolWindow::ALL
                    .into_iter()
                    .find(|tool| tool.key() == window)
                    .map(Self::Tool)
            }),
            None => PanelId::from_key(scope).map(Self::Panel),
        }
    }

    /// The key's `scope` text.
    #[must_use]
    pub fn key(self) -> String {
        let window = match self {
            Self::Panel(panel) => return panel.key().to_owned(),
            Self::Window(panel) => panel.key(),
            Self::Tool(tool) => tool.key(),
        };
        format!("{window}{}", fm_protocol::SHORTCUT_WINDOW_SUFFIX)
    }

    /// The scope as the editor's picker names it.
    #[must_use]
    pub fn label(self, l: Locale) -> String {
        match self {
            Self::Panel(panel) => l.text(panel.title()).to_owned(),
            Self::Window(panel) => l.format(
                Msg::UserShortcutScopeWindow,
                &[("panel", Arg::Str(l.text(panel.title())))],
            ),
            Self::Tool(tool) => l.format(
                Msg::UserShortcutScopeTool,
                &[("tool", Arg::Str(l.text(tool.title())))],
            ),
        }
    }

    /// The picker's hover help for `scope` (`None` answers anywhere):
    /// `general` for anywhere and a panel, else the window's own.
    #[must_use]
    pub const fn hover(scope: Option<Self>, general: Msg) -> Msg {
        match scope {
            Some(Self::Window(_)) => Msg::UserShortcutScopeWindowHover,
            Some(Self::Tool(_)) => Msg::UserShortcutScopeToolHover,
            Some(Self::Panel(_)) | None => general,
        }
    }

    /// The name the key's words give the scope's panel or window.
    #[must_use]
    pub fn words(self, l: Locale) -> (Msg, &'static str) {
        match self {
            Self::Panel(panel) => (Msg::UserShortcutInPanel, l.text(panel.title())),
            Self::Window(panel) => (Msg::UserShortcutInWindow, l.text(panel.title())),
            Self::Tool(tool) => (Msg::UserShortcutInWindow, l.text(tool.title())),
        }
    }
}

/// A key in the console's words with the panel or window it answers in,
/// marked when it is this console's own.
#[must_use]
pub fn key_words(l: Locale, key: &WireShortcutKey, local: bool) -> String {
    let mut keys = l.keys(&key_text(key));
    if let Some(scope) = key.scope.as_deref().and_then(AnswerScope::of) {
        let (message, panel) = scope.words(l);
        keys = l.format(
            message,
            &[("keys", Arg::Str(&keys)), ("panel", Arg::Str(panel))],
        );
    }
    if local {
        l.format(Msg::UserShortcutListLocal, &[("keys", Arg::Str(&keys))])
    } else {
        keys
    }
}

/// Why a console key capture bound nothing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LocalRefusal {
    /// A key a shortcut cannot name.
    Unsupported,
    /// One of the console's own keys, by its reference text.
    Reserved(String),
    /// The key another shortcut already answers here.
    Taken(String),
    /// The console keeps the maximum number of overrides already.
    Limit,
}

/// The Shortcuts window's open state and the draft being edited.
#[allow(clippy::struct_excessive_bools)] // the open window and its two captures
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShortcutsWindow {
    pub open: bool,
    /// The shortcut the draft edits; a new shortcut's id until it is saved.
    pub selected: Option<u64>,
    pub draft: Option<ShortcutSpec>,
    /// The replicated definition the draft was loaded from (`None` for a
    /// new shortcut), so an unchanged draft follows the project.
    loaded: Option<ShortcutSpec>,
    /// Whether the next key press binds the draft's key.
    pub capturing: bool,
    /// Whether that capture binds the key's second stroke (a chord).
    pub capturing_then: bool,
    /// The last capture pressed a key a shortcut cannot name.
    pub unsupported: bool,
    /// Whether the next key press binds the selected shortcut's key on
    /// this console.
    pub capturing_local: bool,
    /// Whether that capture binds the console key's second stroke (a chord).
    pub capturing_local_then: bool,
    /// Why the last console key capture bound nothing.
    pub local_refusal: Option<LocalRefusal>,
    /// The `.fmshortcuts` path typed in the set file row.
    pub file_path: String,
}

impl ShortcutsWindow {
    /// Edits `shortcut` (or nothing when the project has none).
    pub fn select(&mut self, shortcuts: &[ShortcutStatus], shortcut: Option<u64>) {
        let found = shortcut.and_then(|id| shortcuts.iter().find(|found| found.id == id));
        self.selected = found.map(|found| found.id);
        self.draft = found.map(|found| found.spec.clone());
        self.loaded.clone_from(&self.draft);
        self.capturing = false;
        self.capturing_then = false;
        self.unsupported = false;
        self.capturing_local = false;
        self.capturing_local_then = false;
        self.local_refusal = None;
    }

    /// Starts a new draft under the next free id (the lowest free one once
    /// the largest id is taken): cue actions, none yet.
    pub fn new_draft(&mut self, l: Locale, shortcuts: &[ShortcutStatus]) {
        let taken = |id: u64| shortcuts.iter().any(|found| found.id == id);
        let next = shortcuts
            .iter()
            .map(|found| found.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .or_else(|| (1..=u64::MAX).find(|id| !taken(*id)))
            .unwrap_or(1);
        self.selected = Some(next);
        self.draft = Some(ShortcutSpec {
            name: l.format(Msg::IdKindShortcut, &[("id", Arg::Plain(next))]),
            enabled: true,
            key: None,
            osc: None,
            action: WireShortcutAction::Actions(Vec::new()),
        });
        self.loaded = None;
        self.capturing = false;
        self.capturing_then = false;
        self.unsupported = false;
        self.capturing_local = false;
        self.capturing_local_then = false;
        self.local_refusal = None;
    }

    /// Starts a new draft that puts `input` on Preview when fired: the
    /// first step of an alias's or any input's independent shortcut
    /// (IN-024). The operator sets the key or OSC name and saves.
    pub fn new_input_draft(
        &mut self,
        l: Locale,
        shortcuts: &[ShortcutStatus],
        input: InputId,
        input_name: &str,
    ) {
        self.new_draft(l, shortcuts);
        let Some(draft) = &mut self.draft else {
            return;
        };
        draft.name = l.format(Msg::InputShortcutName, &[("name", Arg::Str(input_name))]);
        draft.action = WireShortcutAction::Actions(vec![WireCueAction::Preview {
            input: WireInputTarget::Fixed(WireInputId::from_domain(input)),
        }]);
    }

    /// Whether the draft differs from what it was loaded from.
    #[must_use]
    pub fn dirty(&self) -> bool {
        self.draft != self.loaded
    }

    /// Keeps the draft in step with the replicated shortcuts: an unchanged
    /// draft follows its shortcut, a removed one moves to the first, and a
    /// just-saved draft becomes the loaded one.
    pub fn follow(&mut self, shortcuts: &[ShortcutStatus]) {
        let Some(id) = self.selected else {
            if let Some(first) = shortcuts.first() {
                self.select(shortcuts, Some(first.id));
            }
            return;
        };
        let replicated = shortcuts
            .iter()
            .find(|found| found.id == id)
            .map(|found| found.spec.clone());
        if self.loaded == replicated {
            return;
        }
        match (&self.loaded, replicated) {
            (Some(_), None) => {
                let first = shortcuts.first().map(|found| found.id);
                self.select(shortcuts, first);
            }
            (_, Some(replicated)) if Some(&replicated) == self.draft.as_ref() => {
                self.loaded = Some(replicated);
            }
            (Some(_), Some(_)) if !self.dirty() => {
                let (capturing, capturing_then) = (self.capturing, self.capturing_then);
                let (capturing_local, capturing_local_then) =
                    (self.capturing_local, self.capturing_local_then);
                self.select(shortcuts, Some(id));
                self.capturing = capturing;
                self.capturing_then = capturing_then;
                self.capturing_local = capturing_local;
                self.capturing_local_then = capturing_local_then;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use fm_protocol::{FireValue, WireInputId, WireShortcutAction, WireTargetBindings};

    use super::*;

    fn targets() -> WireTargetBindings {
        WireTargetBindings {
            preview: Some(WireInputId::new(core::num::NonZeroU128::new(4).unwrap())),
            ..WireTargetBindings::default()
        }
    }

    #[test]
    fn shortcut_intents_map_to_exact_protocol_payloads() {
        let spec = ShortcutSpec {
            name: "Cut".into(),
            enabled: true,
            key: None,
            osc: Some("cut".into()),
            action: WireShortcutAction::Script { script: 3 },
        };
        assert_eq!(
            ShortcutIntent::Set {
                shortcut: 2,
                spec: Box::new(spec.clone()),
            }
            .command_payload(),
            CommandPayload::SetShortcut {
                shortcut: 2,
                spec: Box::new(spec),
                position: None,
            }
        );
        assert_eq!(
            ShortcutIntent::Remove { shortcut: 2 }.command_payload(),
            CommandPayload::RemoveShortcut { shortcut: 2 }
        );
        let bindings = targets();
        let value = FireValue::new(1_000).unwrap();
        assert_eq!(
            ShortcutIntent::Fire {
                shortcut: 2,
                targets: bindings,
                value: Some(value),
            }
            .command_payload(),
            CommandPayload::FireShortcut {
                shortcut: 2,
                targets: bindings,
                value: Some(value),
            }
        );
    }

    #[test]
    fn answer_scopes_round_trip_every_panel_window_and_tool_with_words() {
        let scopes: Vec<_> = AnswerScope::all().collect();
        assert_eq!(scopes.len(), 2 * PanelId::ALL.len() + ToolWindow::ALL.len());
        for scope in scopes {
            let text = scope.key();
            assert!(fm_protocol::shortcut_scope_is_valid(&text), "{text}");
            assert_eq!(AnswerScope::of(&text), Some(scope));
        }
        assert_eq!(
            AnswerScope::of("mixer-window"),
            Some(AnswerScope::Window(PanelId::Mixer))
        );
        assert_eq!(AnswerScope::of("timeline-window"), None);
        assert_eq!(
            AnswerScope::Tool(ToolWindow::Color).label(Locale::ENGLISH),
            "Colour grade window"
        );
        assert_eq!(
            AnswerScope::hover(
                Some(AnswerScope::Tool(ToolWindow::Designer)),
                Msg::UserShortcutScopeHover
            ),
            Msg::UserShortcutScopeToolHover
        );

        let key = |name: &str, scope: Option<&str>| WireShortcutKey {
            key: name.into(),
            command: false,
            shift: true,
            alt: false,
            then: None,
            scope: scope.map(str::to_owned),
        };
        assert_eq!(
            key_words(Locale::ENGLISH, &key("F9", Some("animation-window")), false),
            "Shift+F9 in the Animation window"
        );
        assert_eq!(
            key_words(Locale::ENGLISH, &key("F9", None), true),
            "Shift+F9 (this console)"
        );
        let spanish = Locale::new(crate::i18n::Language::Spanish);
        assert!(
            key_words(spanish, &key("F9", Some("mixer-window")), true)
                .starts_with("Mayús+F9 en la ventana de ")
        );
    }

    #[test]
    fn shortcuts_window_selects_drafts_inputs_and_follows_changes() {
        let spec = |name: &str| ShortcutSpec {
            name: name.into(),
            enabled: true,
            key: None,
            osc: None,
            action: WireShortcutAction::Actions(Vec::new()),
        };
        let shortcuts = vec![
            ShortcutStatus {
                id: 1,
                spec: spec("One"),
            },
            ShortcutStatus {
                id: 3,
                spec: spec("Three"),
            },
        ];
        let mut window = ShortcutsWindow::default();
        assert!(!window.open);
        window.select(&shortcuts, Some(3));
        assert_eq!(window.selected, Some(3));
        assert_eq!(window.draft.as_ref().unwrap().name, "Three");
        assert!(!window.dirty());
        window.capturing = true;
        window.select(&shortcuts, Some(9));
        assert_eq!(window.selected, None);
        assert_eq!(window.draft, None);
        assert!(!window.capturing);

        window.new_draft(Locale::ENGLISH, &shortcuts);
        assert_eq!(window.selected, Some(4));
        assert_eq!(
            window.draft.as_ref().unwrap().name,
            Locale::ENGLISH.format(Msg::IdKindShortcut, &[("id", Arg::Plain(4))])
        );
        assert!(window.dirty());
        let input = InputId::new(core::num::NonZeroU128::new(7).unwrap());
        window.new_input_draft(Locale::ENGLISH, &shortcuts, input, "Camera 1");
        let draft = window.draft.as_ref().unwrap();
        assert_eq!(draft.name, "Camera 1 shortcut");
        assert_eq!(
            draft.action,
            WireShortcutAction::Actions(vec![WireCueAction::Preview {
                input: WireInputTarget::Fixed(WireInputId::from_domain(input)),
            }])
        );

        window.select(&shortcuts, Some(1));
        window.capturing = true;
        let mut changed = shortcuts.clone();
        changed[0].spec.name = "Renamed".into();
        window.follow(&changed);
        assert_eq!(window.draft.as_ref().unwrap().name, "Renamed");
        assert!(window.capturing);
        window.draft.as_mut().unwrap().name = "Edited".into();
        window.follow(&changed);
        assert_eq!(window.draft.as_ref().unwrap().name, "Edited");
        window.follow(&shortcuts[1..]);
        assert_eq!(window.selected, Some(3));

        window.file_path = "desk.fmshortcuts".into();
        assert_eq!(window.file_path, "desk.fmshortcuts");
        assert_eq!(
            LocalRefusal::Taken("Lower third".into()),
            LocalRefusal::Taken("Lower third".into())
        );
    }
}
