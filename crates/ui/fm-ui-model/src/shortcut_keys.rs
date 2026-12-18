//! Console-local shortcut key overrides and key-text preferences (RC-004).
//!
//! A project shortcut carries the key the show gives it, shared by every
//! console. An operator may give a shortcut another key on this console, or
//! no key here at all, without touching the project: the override is a
//! console preference, kept per project and shortcut id, saved with the
//! other preferences and never sent to the daemon.
//!
//! On this console a shortcut answers its override when it has one, else its
//! project key. An override wins over another shortcut's project key (that
//! shortcut then has no key here until the clash is gone); a key the console
//! keeps for itself never fires a shortcut. An override is any key a project
//! key may be: a chord (a second stroke after the first), a mouse button, and
//! scoped to one console panel or a panel's pop-out window; overrides clash
//! exactly as project keys do, where their strokes and scopes overlap.
//!
//! In the preferences file each override is one line,
//! `shortcut.key.<project id>.<shortcut id> = <key>`, where the key is
//! written as the console shows it (`Ctrl+Shift+Alt+F9`, modifiers in that
//! order; a chord `Ctrl+K, 1`), followed by ` @<scope>` when it answers in
//! one panel or window (`Ctrl+K, 1 @cues-window`), or `none` for no key on
//! this console.
//!
//! This module is toolkit-free: shells draw the keys, the shared model formats
//! and parses them and keeps the console overrides.

use std::collections::BTreeMap;

use fm_protocol::WireShortcutKey;
use fm_types::ProjectId;

/// Most overrides one console keeps, over every project.
pub const MAX_KEY_OVERRIDES: usize = 1024;

/// The preference key prefix of an override.
const PREFIX: &str = "shortcut.key.";
/// The preference value of "no key on this console".
const NONE: &str = "none";

/// The console's key overrides, by project and shortcut id.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShortcutKeyOverrides {
    entries: BTreeMap<(u128, u64), Option<WireShortcutKey>>,
}

impl ShortcutKeyOverrides {
    /// The override of `shortcut` in `project`: `None` when it has none,
    /// `Some(&None)` for no key on this console.
    #[must_use]
    pub fn get(&self, project: ProjectId, shortcut: u64) -> Option<&Option<WireShortcutKey>> {
        self.entries.get(&(project.get().get(), shortcut))
    }

    /// Gives `shortcut` in `project` the key `key` (or no key) on this
    /// console. Returns `false`, changing nothing, when the key is not a
    /// key a project shortcut may hold or the console already keeps
    /// [`MAX_KEY_OVERRIDES`] others.
    pub fn set(&mut self, project: ProjectId, shortcut: u64, key: Option<WireShortcutKey>) -> bool {
        if key
            .as_ref()
            .is_some_and(|key| !fm_protocol::shortcut_key_is_valid(key))
            || shortcut == 0
        {
            return false;
        }
        let entry = (project.get().get(), shortcut);
        if !self.entries.contains_key(&entry) && self.entries.len() >= MAX_KEY_OVERRIDES {
            return false;
        }
        self.entries.insert(entry, key);
        true
    }

    /// Returns `shortcut` in `project` to its project key on this console.
    pub fn clear(&mut self, project: ProjectId, shortcut: u64) {
        self.entries.remove(&(project.get().get(), shortcut));
    }

    /// How many overrides the console keeps.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the console keeps no override.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The preference lines that reproduce these overrides, in order.
    #[must_use]
    pub fn preference_entries(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .map(|((project, shortcut), key)| {
                (
                    format!("{PREFIX}{project}.{shortcut}"),
                    key.as_ref().map_or_else(|| NONE.to_owned(), key_preference),
                )
            })
            .collect()
    }

    /// Takes in one preference line; `false` when `key` is not an override
    /// line or `value` does not parse (the line is then ignored).
    pub fn apply_preference(&mut self, key: &str, value: &str) -> bool {
        let Some((project, shortcut)) = key
            .strip_prefix(PREFIX)
            .and_then(|rest| rest.split_once('.'))
        else {
            return false;
        };
        let (Some(project), Some(shortcut)) = (
            canonical::<u128>(project)
                .and_then(core::num::NonZeroU128::new)
                .map(ProjectId::new),
            canonical::<u64>(shortcut),
        ) else {
            return false;
        };
        let key = if value == NONE {
            None
        } else {
            match parse_key_text(value) {
                Some(key) => Some(key),
                None => return false,
            }
        };
        self.set(project, shortcut, key)
    }
}

/// A decimal number without sign or leading zeros.
fn canonical<T: core::str::FromStr>(text: &str) -> Option<T> {
    (!text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0')))
    .then(|| text.parse().ok())
    .flatten()
}

/// What separates a key from the scope it answers in, in a preference.
const SCOPE_MARK: &str = " @";

/// `Ctrl+Shift+Alt+F9`, or a chord `Ctrl+K, 1`: a shortcut key's strokes
/// as the keyboard reference writes a combination (see
/// `Locale::keys` for the console's words); its scope is shown apart.
#[must_use]
pub fn key_text(key: &WireShortcutKey) -> String {
    let mut text = stroke_text(key);
    if let Some(then) = &key.then {
        text.push_str(", ");
        text.push_str(&stroke_text(then));
    }
    text
}

/// One stroke of a key: `Ctrl+Shift+Alt+F9`.
fn stroke_text(key: &WireShortcutKey) -> String {
    let mut text = String::new();
    for (held, name) in [
        (key.command, "Ctrl"),
        (key.shift, "Shift"),
        (key.alt, "Alt"),
    ] {
        if held {
            text.push_str(name);
            text.push('+');
        }
    }
    text.push_str(&key.key);
    text
}

/// A key as its preference writes it: [`key_text`] and ` @<scope>` when it
/// is scoped.
#[must_use]
pub fn key_preference(key: &WireShortcutKey) -> String {
    let mut text = key_text(key);
    if let Some(scope) = &key.scope {
        text.push_str(SCOPE_MARK);
        text.push_str(scope);
    }
    text
}

/// Parses a key written by [`key_preference`]: one or two strokes
/// separated by `, `, each as [`parse_stroke_text`] reads it, and an
/// optional ` @<scope>`; `None` unless it is a key a project shortcut may
/// hold.
#[must_use]
pub fn parse_key_text(text: &str) -> Option<WireShortcutKey> {
    let (strokes, scope) = match text.split_once(SCOPE_MARK) {
        Some((strokes, scope)) => (strokes, Some(scope.to_owned())),
        None => (text, None),
    };
    let (first, then) = match strokes.split_once(", ") {
        Some((first, then)) => (first, Some(parse_stroke_text(then)?)),
        None => (strokes, None),
    };
    let key = WireShortcutKey {
        then: then.map(Box::new),
        scope,
        ..parse_stroke_text(first)?
    };
    fm_protocol::shortcut_key_is_valid(&key).then_some(key)
}

/// Parses one stroke written by [`key_text`] (`Ctrl+Shift+Alt+F9`, each
/// modifier at most once, in that order).
#[must_use]
pub fn parse_stroke_text(text: &str) -> Option<WireShortcutKey> {
    let mut rest = text;
    let mut take = |name: &str| {
        let after = rest
            .strip_prefix(name)
            .and_then(|after| after.strip_prefix('+'));
        if let Some(after) = after {
            rest = after;
        }
        after.is_some()
    };
    let command = take("Ctrl");
    let shift = take("Shift");
    let alt = take("Alt");
    let key = WireShortcutKey {
        key: rest.to_owned(),
        command,
        shift,
        alt,
        then: None,
        scope: None,
    };
    fm_protocol::shortcut_key_is_valid(&key).then_some(key)
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use super::*;

    fn project(value: u128) -> ProjectId {
        ProjectId::new(NonZeroU128::new(value).unwrap())
    }

    fn key(name: &str, command: bool, shift: bool, alt: bool) -> WireShortcutKey {
        WireShortcutKey {
            key: name.into(),
            command,
            shift,
            alt,
            then: None,
            scope: None,
        }
    }

    #[test]
    fn key_text_formats_strokes_chords_and_scopes() {
        assert_eq!(key_text(&key("F9", true, true, true)), "Ctrl+Shift+Alt+F9");
        let mut chord = key("K", true, false, false);
        chord.then = Some(Box::new(key("1", false, false, false)));
        assert_eq!(key_text(&chord), "Ctrl+K, 1");
        chord.scope = Some("cues-window".into());
        assert_eq!(key_preference(&chord), "Ctrl+K, 1 @cues-window");
        assert_eq!(parse_key_text("Ctrl+K, 1 @cues-window"), Some(chord));
        assert_eq!(
            parse_stroke_text("Shift+MouseBack"),
            Some(key("MouseBack", false, true, false))
        );
        assert_eq!(parse_stroke_text("Shift+Ctrl+F9"), None);
        assert_eq!(parse_key_text("Ctrl+K, 1, 2"), None);
        assert_eq!(parse_key_text("Ctrl+K @timeline"), None);
    }

    #[test]
    fn overrides_are_kept_per_project_and_shortcut() {
        let mut overrides = ShortcutKeyOverrides::default();
        assert!(overrides.set(project(7), 1, Some(key("F2", true, false, false))));
        assert!(overrides.set(project(7), 2, None));
        assert_eq!(
            overrides.get(project(7), 1),
            Some(&Some(key("F2", true, false, false)))
        );
        assert_eq!(overrides.get(project(7), 2), Some(&None));
        assert_eq!(overrides.get(project(8), 1), None);
        overrides.clear(project(7), 2);
        assert_eq!(overrides.get(project(7), 2), None);
        // Not a key a shortcut may hold, or shortcut id zero.
        assert!(!overrides.set(project(7), 3, Some(key("F+", false, false, false))));
        assert!(!overrides.set(project(7), 0, None));
        // A console key may be a chord, a mouse button, and scoped, as a
        // project key may (a mouse button as either stroke of a chord),
        // but not a scope the console lacks.
        let mut chord = key("K", true, false, false);
        chord.then = Some(Box::new(key("1", false, false, false)));
        assert!(overrides.set(project(7), 3, Some(chord.clone())));
        let mut scoped = key("K", true, false, false);
        scoped.scope = Some("cues-window".into());
        assert!(overrides.set(project(7), 4, Some(scoped)));
        let mut mouse = key("MouseBack", false, false, true);
        mouse.scope = Some("mixer".into());
        assert!(overrides.set(project(7), 5, Some(mouse.clone())));
        mouse.then = Some(Box::new(key("1", false, false, false)));
        assert!(overrides.set(project(7), 6, Some(mouse)));
        // A tool window is a scope too (Colour, Animation, Designer).
        let mut tool = key("F9", false, false, false);
        tool.scope = Some("animation-window".into());
        assert!(overrides.set(project(7), 8, Some(tool.clone())));
        tool.scope = Some("animation".into());
        assert!(!overrides.set(project(7), 9, Some(tool)));
        let mut unknown = chord;
        unknown.scope = Some("timeline".into());
        assert!(!overrides.set(project(7), 7, Some(unknown)));
        assert_eq!(overrides.len(), 6);
    }

    #[test]
    fn overrides_round_trip_through_preference_lines() {
        let mut overrides = ShortcutKeyOverrides::default();
        overrides.set(project(42), 3, Some(key("F9", true, true, true)));
        overrides.set(project(42), 4, Some(key("J", false, false, true)));
        overrides.set(project(u128::MAX), 9, None);
        let mut chord = key("K", true, false, false);
        chord.then = Some(Box::new(key("1", false, true, false)));
        chord.scope = Some("cues-window".into());
        overrides.set(project(42), 5, Some(chord));
        let mut middle = key("MouseMiddle", true, false, false);
        middle.scope = Some("mixer".into());
        overrides.set(project(42), 6, Some(middle));
        let mut back_chord = key("MouseBack", false, false, false);
        back_chord.then = Some(Box::new(key("MouseForward", false, false, true)));
        overrides.set(project(42), 7, Some(back_chord));
        let mut tool = key("G", false, true, false);
        tool.scope = Some("color-window".into());
        overrides.set(project(42), 8, Some(tool));
        let lines = overrides.preference_entries();
        assert_eq!(
            lines,
            vec![
                (
                    "shortcut.key.42.3".to_owned(),
                    "Ctrl+Shift+Alt+F9".to_owned()
                ),
                ("shortcut.key.42.4".to_owned(), "Alt+J".to_owned()),
                (
                    "shortcut.key.42.5".to_owned(),
                    "Ctrl+K, Shift+1 @cues-window".to_owned()
                ),
                (
                    "shortcut.key.42.6".to_owned(),
                    "Ctrl+MouseMiddle @mixer".to_owned()
                ),
                (
                    "shortcut.key.42.7".to_owned(),
                    "MouseBack, Alt+MouseForward".to_owned()
                ),
                (
                    "shortcut.key.42.8".to_owned(),
                    "Shift+G @color-window".to_owned()
                ),
                (format!("shortcut.key.{}.9", u128::MAX), "none".to_owned()),
            ]
        );
        let mut restored = ShortcutKeyOverrides::default();
        for (key, value) in &lines {
            assert!(restored.apply_preference(key, value), "{key}");
        }
        assert_eq!(restored, overrides);
        // Malformed lines are ignored.
        let mut ignored = ShortcutKeyOverrides::default();
        for (key, value) in [
            ("shortcut.key.0.3", "F9"),
            ("shortcut.key.42.03", "F9"),
            ("shortcut.key.42", "F9"),
            ("shortcut.key.x.3", "F9"),
            ("shortcut.key.42.3", "Shift+Ctrl+F9"),
            ("shortcut.key.42.3", "Ctrl+"),
            ("shortcut.key.42.3", ""),
            ("shortcut.key.42.3", "Ctrl+K,1"),
            ("shortcut.key.42.3", "Ctrl+K, 1, 2"),
            ("shortcut.key.42.3", "Ctrl+K, Mouse+"),
            ("shortcut.key.42.3", "Ctrl+K @timeline"),
            ("shortcut.key.42.3", "Ctrl+K @color"),
            ("shortcut.key.42.3", "Ctrl+K @"),
            ("shortcut.key.42.3", "Ctrl+K @cues @mixer"),
            ("shortcut.key.42.3", " @cues"),
            ("layout.panel", "F9"),
        ] {
            assert!(!ignored.apply_preference(key, value), "{key} = {value}");
        }
        assert!(ignored.is_empty());
    }

    #[test]
    fn the_console_keeps_a_bounded_number_of_overrides() {
        let mut overrides = ShortcutKeyOverrides::default();
        for shortcut in 1..=MAX_KEY_OVERRIDES as u64 {
            assert!(overrides.set(project(1), shortcut, None));
        }
        assert!(!overrides.set(project(2), 1, None));
        // Changing one it keeps is still allowed.
        assert!(overrides.set(project(1), 1, Some(key("F1", false, false, false))));
    }
}
