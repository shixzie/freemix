//! Toolkit-free user-shortcut intents and scoped-key presentation (RC-004).
//!
//! A studio shell edits and fires project shortcuts through these intents;
//! [`ShortcutIntent::command_payload`] maps each to its exact protocol
//! command. Selection binding of a fire's targets lives in
//! [`crate::selection`]; key answer scopes and their operator wording live
//! here so every shell names panels, pop-out windows and tool windows the
//! same way.

use fm_protocol::{CommandPayload, ShortcutSpec, WireShortcutKey, WireTargetBindings};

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
}
