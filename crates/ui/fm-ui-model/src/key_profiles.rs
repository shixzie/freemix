//! Toolkit-free console key-profile storage, preferences, and `.fmkeys`
//! import/export (RC-004).
//!
//! A console keeps two built-in profiles and up to [`MAX_CUSTOM_PROFILES`]
//! operator profiles. The built-in keys and the profile storage live in the
//! model; a shell supplies its own stroke type and keymap implementation
//! through [`ProfileBase`], [`ProfileKey`], and [`ProfileKeymap`]. This keeps
//! the preference file contract, validation order, export text, and import
//! rules identical in every shell.

use std::collections::BTreeMap;

use crate::device_workflow::{
    ConsoleAction, ConsoleKeymap, HidBindings, KeyStroke, KeymapRefusal, MidiBindings,
    MidiValueTarget,
};
use crate::i18n::{Locale, Msg};

/// Most profiles of their own an operator keeps.
pub const MAX_CUSTOM_PROFILES: usize = 8;
/// Longest custom profile name, in UTF-8 bytes.
pub const MAX_PROFILE_NAME_BYTES: usize = 48;
/// Longest `.fmkeys` file read.
pub const MAX_KEY_FILE_BYTES: usize = 64 * 1024;

const PREFIX: &str = "keymap.";
const PROFILE_KEY: &str = "keymap.profile";
const CUSTOM_PREFIX: &str = "keymap.custom.";
const NONE: &str = "none";

/// A key press representation used by a shell's key profiles.
pub trait ProfileKey: Copy + Eq + core::fmt::Debug {
    /// Parses the written form of a stroke.
    fn parse_key(text: &str) -> Option<Self>;
    /// Writes the stroke as the console writes a key.
    fn key_text(self) -> String;
    /// The fixed console key this stroke would take, if any.
    fn fixed_key(self) -> Option<&'static str>;
}

/// Keymap operations the profile store needs from a shell.
pub trait ProfileKeymap<S: ProfileKey>: Clone + Eq {
    /// The stroke bound to `action`, if any.
    fn stroke_of(&self, action: ConsoleAction) -> Option<S>;
    /// The action already bound to `stroke`, if any.
    fn owner_of(&self, stroke: S) -> Option<ConsoleAction>;
    /// Applies a validated bindings change.
    fn set_unchecked(&mut self, action: ConsoleAction, stroke: Option<S>);
    /// Validates changing `action` to `stroke` against this keymap.
    ///
    /// # Errors
    ///
    /// Returns why the change is refused.
    fn check_change(&self, action: ConsoleAction, stroke: Option<S>) -> Result<(), KeyRefusal>;
}

/// The shell-provided built-in profile vocabulary.
pub trait ProfileBase: Copy + Default + Eq + core::fmt::Debug {
    /// The shell's stroke representation.
    type Stroke: ProfileKey;
    /// The shell's keymap representation.
    type Keymap: ProfileKeymap<Self::Stroke>;

    /// The profile's name in the preferences file.
    fn token(self) -> &'static str;
    /// Parses [`Self::token`].
    fn from_token(token: &str) -> Option<Self>;
    /// The profile's name in the console language.
    fn title(self) -> Msg;
    /// The profile's keys.
    fn keymap(self) -> Self::Keymap;
}

impl ProfileKey for KeyStroke {
    fn parse_key(text: &str) -> Option<Self> {
        Self::parse(text)
    }

    fn key_text(self) -> String {
        Self::text(self)
    }

    fn fixed_key(self) -> Option<&'static str> {
        crate::device_workflow::fixed_console_key(self)
    }
}

impl ProfileKeymap<KeyStroke> for ConsoleKeymap {
    fn stroke_of(&self, action: ConsoleAction) -> Option<KeyStroke> {
        Self::stroke(self, action)
    }

    fn owner_of(&self, stroke: KeyStroke) -> Option<ConsoleAction> {
        Self::owner(self, stroke)
    }

    fn set_unchecked(&mut self, action: ConsoleAction, stroke: Option<KeyStroke>) {
        Self::set_unchecked(self, action, stroke);
    }

    fn check_change(
        &self,
        action: ConsoleAction,
        stroke: Option<KeyStroke>,
    ) -> Result<(), KeyRefusal> {
        let mut keymap = self.clone();
        keymap.set_key(action, stroke).map_err(KeyRefusal::from)
    }
}

/// The profile the console answers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProfileChoice<B> {
    Builtin(B),
    /// The operator's profile at this index.
    Custom(usize),
}

impl<B: ProfileBase> Default for ProfileChoice<B> {
    fn default() -> Self {
        Self::Builtin(B::default())
    }
}

/// Why a key cannot go to an action in a profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyRefusal {
    /// The console keeps the key outside every profile (its reference
    /// text).
    Fixed(&'static str),
    /// Another action of the profile has the key.
    Taken(ConsoleAction),
    /// A built-in profile cannot change.
    Builtin,
    /// No such profile.
    Missing,
}

impl From<KeymapRefusal> for KeyRefusal {
    fn from(refusal: KeymapRefusal) -> Self {
        match refusal {
            KeymapRefusal::Fixed(keys) => Self::Fixed(keys),
            KeymapRefusal::Taken(action) => Self::Taken(action),
            // The profile refusal vocabulary has no separate action or mouse
            // bound; map those refusals to the nearest existing reason.
            KeymapRefusal::InvalidAction(_)
            | KeymapRefusal::DuplicateAction(_)
            | KeymapRefusal::UnsupportedKey => Self::Missing,
        }
    }
}

/// One profile of the operator's own: a built-in profile with some
/// actions given other keys or none.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CustomProfile<B: ProfileBase> {
    pub name: String,
    pub base: B,
    /// The actions whose key differs from the base profile's.
    changes: BTreeMap<ConsoleAction, Option<B::Stroke>>,
}

impl<B: ProfileBase> CustomProfile<B> {
    /// A copy of `base` named `name`.
    #[must_use]
    pub fn new(name: impl Into<String>, base: B) -> Self {
        Self {
            name: name.into(),
            base,
            changes: BTreeMap::new(),
        }
    }

    /// The profile's keys.
    #[must_use]
    pub fn keymap(&self) -> B::Keymap {
        let mut keymap = ProfileBase::keymap(self.base);
        for (action, stroke) in &self.changes {
            keymap.set_unchecked(*action, *stroke);
        }
        keymap
    }

    /// Whether `action` has another key here than in the base profile.
    #[must_use]
    pub fn changed(&self, action: ConsoleAction) -> bool {
        self.changes.contains_key(&action)
    }
}

/// Why a `.fmkeys` file adds no profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyFileError {
    /// The operator already has [`MAX_CUSTOM_PROFILES`] profiles.
    Full,
    /// The file is too long or names no usable profile.
    Invalid,
}

/// Whether `name` is a usable custom profile name: non-blank, at most
/// [`MAX_PROFILE_NAME_BYTES`], and free of control characters.
#[must_use]
pub fn profile_name_is_valid(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= MAX_PROFILE_NAME_BYTES
        && !name.chars().any(char::is_control)
}

/// The console's profiles: the built-in ones, the operator's, and which
/// one the console answers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsoleKeyProfiles<B: ProfileBase> {
    active: ProfileChoice<B>,
    custom: Vec<CustomProfile<B>>,
    /// This console's MIDI controller bindings (RC-005), saved with the
    /// profiles.
    pub midi: MidiBindings,
    /// This console's HID controller bindings (RC-005), saved with the
    /// profiles.
    pub hid: HidBindings,
}

impl<B: ProfileBase> Default for ConsoleKeyProfiles<B> {
    fn default() -> Self {
        Self {
            active: ProfileChoice::default(),
            custom: Vec::new(),
            midi: MidiBindings::default(),
            hid: HidBindings::default(),
        }
    }
}

/// The Key profiles window's open, selection, capture and learning state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyProfilesWindow<B: ProfileBase> {
    pub open: bool,
    /// The profile shown.
    pub selected: ProfileChoice<B>,
    /// The action waiting for its key.
    pub capturing: Option<ConsoleAction>,
    /// Why the last key change was refused, in the console's words.
    pub refusal: Option<String>,
    /// The selected custom profile's name as typed.
    pub name: String,
    /// The `.fmkeys` path typed for export and import.
    pub file_path: String,
    /// The action the next MIDI press binds (RC-005).
    pub midi_learning: Option<ConsoleAction>,
    /// The continuous value the next MIDI controller binds.
    pub midi_value_learning: Option<MidiValueTarget>,
    /// The action the next HID press binds (RC-005).
    pub hid_learning: Option<ConsoleAction>,
}

impl<B: ProfileBase> Default for KeyProfilesWindow<B> {
    fn default() -> Self {
        Self {
            open: false,
            selected: ProfileChoice::default(),
            capturing: None,
            refusal: None,
            name: String::new(),
            file_path: String::new(),
            midi_learning: None,
            midi_value_learning: None,
            hid_learning: None,
        }
    }
}

impl<B: ProfileBase> KeyProfilesWindow<B> {
    /// Opens the window on the active profile, resetting the selected
    /// profile, name, capture and refusal when it was closed.
    pub fn open(&mut self, l: Locale, profiles: &ConsoleKeyProfiles<B>) {
        if !self.open {
            self.selected = profiles.active();
            self.capturing = None;
            self.refusal = None;
            self.name = profiles.name(l, self.selected);
        }
        self.open = true;
    }

    /// Closes the window and cancels key capture.
    pub fn close(&mut self) {
        self.open = false;
        self.capturing = None;
    }
}

impl<B: ProfileBase> ConsoleKeyProfiles<B> {
    /// The profile the console answers.
    #[must_use]
    pub const fn active(&self) -> ProfileChoice<B> {
        self.active
    }

    /// The keys of the profile the console answers.
    #[must_use]
    pub fn active_keymap(&self) -> B::Keymap {
        self.keymap(self.active)
            .unwrap_or_else(|| B::default().keymap())
    }

    /// The keys of `choice`, if it names a profile.
    #[must_use]
    pub fn keymap(&self, choice: ProfileChoice<B>) -> Option<B::Keymap> {
        match choice {
            ProfileChoice::Builtin(profile) => Some(profile.keymap()),
            ProfileChoice::Custom(index) => self.custom.get(index).map(CustomProfile::keymap),
        }
    }

    /// The operator's profiles, in order.
    #[must_use]
    pub fn custom(&self) -> &[CustomProfile<B>] {
        &self.custom
    }

    /// The name `choice` shows.
    #[must_use]
    pub fn name(&self, l: Locale, choice: ProfileChoice<B>) -> String {
        match choice {
            ProfileChoice::Builtin(profile) => l.text(profile.title()).to_owned(),
            ProfileChoice::Custom(index) => self
                .custom
                .get(index)
                .map_or_else(String::new, |profile| profile.name.clone()),
        }
    }

    /// Makes the console answer `choice`; `false` when it names no profile.
    pub fn choose(&mut self, choice: ProfileChoice<B>) -> bool {
        if self.keymap(choice).is_none() {
            return false;
        }
        self.active = choice;
        true
    }

    /// Adds a copy of `from` named `name` and returns its choice, or `None`
    /// at [`MAX_CUSTOM_PROFILES`], for an unusable name, or when `from`
    /// names no profile.
    pub fn add(&mut self, name: &str, from: ProfileChoice<B>) -> Option<ProfileChoice<B>> {
        if self.custom.len() >= MAX_CUSTOM_PROFILES || !profile_name_is_valid(name) {
            return None;
        }
        let profile = match from {
            ProfileChoice::Builtin(base) => CustomProfile::new(name, base),
            ProfileChoice::Custom(index) => CustomProfile {
                name: name.to_owned(),
                ..self.custom.get(index)?.clone()
            },
        };
        self.custom.push(profile);
        Some(ProfileChoice::Custom(self.custom.len() - 1))
    }

    /// Removes the operator's profile `index`; the console answers its
    /// default when that was the active one.
    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.custom.len() {
            return false;
        }
        self.custom.remove(index);
        self.active = match self.active {
            ProfileChoice::Custom(active) if active == index => ProfileChoice::default(),
            ProfileChoice::Custom(active) if active > index => ProfileChoice::Custom(active - 1),
            other => other,
        };
        true
    }

    /// Renames the operator's profile `index`; `false` for an unusable name.
    pub fn rename(&mut self, index: usize, name: &str) -> bool {
        match self.custom.get_mut(index) {
            Some(profile) if profile_name_is_valid(name) => {
                name.clone_into(&mut profile.name);
                true
            }
            _ => false,
        }
    }

    /// Gives `action` the key `stroke` (or none) in the operator's profile
    /// `index`.
    ///
    /// # Errors
    ///
    /// [`KeyRefusal`] when the key is the console's own, another action of
    /// the profile has it, or `index` names no profile.
    pub fn set_key(
        &mut self,
        index: usize,
        action: ConsoleAction,
        stroke: Option<B::Stroke>,
    ) -> Result<(), KeyRefusal> {
        let profile = self.custom.get_mut(index).ok_or(KeyRefusal::Missing)?;
        let current = profile.keymap();
        current.check_change(action, stroke)?;
        if ProfileBase::keymap(profile.base).stroke_of(action) == stroke {
            profile.changes.remove(&action);
        } else {
            profile.changes.insert(action, stroke);
        }
        Ok(())
    }

    /// Returns `action` to its base profile's key in the operator's profile
    /// `index`.
    ///
    /// # Errors
    ///
    /// [`KeyRefusal::Taken`] when another action has taken that key since.
    pub fn reset_key(&mut self, index: usize, action: ConsoleAction) -> Result<(), KeyRefusal> {
        let base = self.custom.get(index).ok_or(KeyRefusal::Missing)?.base;
        let stroke = ProfileBase::keymap(base).stroke_of(action);
        self.set_key(index, action, stroke)
    }

    /// The preference lines that reproduce these profiles, in order.
    #[must_use]
    pub fn preference_entries(&self) -> Vec<(String, String)> {
        let mut entries = Vec::new();
        if self.active != ProfileChoice::default() {
            let value = match self.active {
                ProfileChoice::Builtin(profile) => profile.token().to_owned(),
                ProfileChoice::Custom(index) => format!("custom.{}", index + 1),
            };
            entries.push((PROFILE_KEY.to_owned(), value));
        }
        for (index, profile) in self.custom.iter().enumerate() {
            let prefix = format!("{CUSTOM_PREFIX}{}.", index + 1);
            entries.push((format!("{prefix}name"), profile.name.clone()));
            entries.push((
                format!("{prefix}base"),
                ProfileBase::token(profile.base).to_owned(),
            ));
            for (action, stroke) in &profile.changes {
                entries.push((
                    format!("{prefix}{}", action.token()),
                    stroke.map_or_else(|| NONE.to_owned(), ProfileKey::key_text),
                ));
            }
        }
        entries.extend(self.midi.preference_entries());
        entries.extend(self.hid.preference_entries());
        entries
    }

    /// Takes in one preference line; `false` when `key` is not a key
    /// profile line or `value` does not parse (the line is then ignored).
    /// Lines may come in any order; [`Self::finish_preferences`] drops what
    /// they leave unusable.
    pub fn apply_preference(&mut self, key: &str, value: &str) -> bool {
        if MidiBindings::is_preference_key(key) {
            return self.midi.apply_preference(key, value);
        }
        if HidBindings::is_preference_key(key) {
            return self.hid.apply_preference(key, value);
        }
        if key == PROFILE_KEY {
            let choice = match value.strip_prefix("custom.") {
                Some(position) => position
                    .parse::<usize>()
                    .ok()
                    .filter(|position| (1..=MAX_CUSTOM_PROFILES).contains(position))
                    .map(|position| ProfileChoice::Custom(position - 1)),
                None => <B as ProfileBase>::from_token(value).map(ProfileChoice::Builtin),
            };
            return choice.is_some_and(|choice| {
                self.active = choice;
                true
            });
        }
        let Some((position, field)) = key
            .strip_prefix(CUSTOM_PREFIX)
            .and_then(|rest| rest.split_once('.'))
        else {
            return false;
        };
        let Some(index) = position
            .parse::<usize>()
            .ok()
            .filter(|position| (1..=MAX_CUSTOM_PROFILES).contains(position))
            .map(|position| position - 1)
        else {
            return false;
        };
        while self.custom.len() <= index {
            self.custom
                .push(CustomProfile::new(String::new(), B::default()));
        }
        let profile = &mut self.custom[index];
        match field {
            "name" if profile_name_is_valid(value) => {
                value.clone_into(&mut profile.name);
                true
            }
            "base" => <B as ProfileBase>::from_token(value).is_some_and(|base| {
                profile.base = base;
                true
            }),
            token => {
                let Some(action) = ConsoleAction::from_token(token) else {
                    return false;
                };
                let stroke = if value == NONE {
                    None
                } else {
                    match <B::Stroke as ProfileKey>::parse_key(value) {
                        Some(stroke) => Some(stroke),
                        None => return false,
                    }
                };
                profile.changes.insert(action, stroke);
                true
            }
        }
    }

    /// Settles what [`Self::apply_preference`] read: profiles without a
    /// usable name are dropped (and with them the choice of one), changes
    /// equal to the base key are forgotten, and a change that takes a
    /// console key or another action's key is dropped.
    pub fn finish_preferences(&mut self) {
        let mut kept = Vec::new();
        let mut moved = vec![None; self.custom.len()];
        for (index, profile) in std::mem::take(&mut self.custom).into_iter().enumerate() {
            if profile_name_is_valid(&profile.name) {
                moved[index] = Some(kept.len());
                kept.push(profile);
            }
        }
        for profile in &mut kept {
            let base = ProfileBase::keymap(profile.base);
            let mut changes: Vec<_> = std::mem::take(&mut profile.changes)
                .into_iter()
                .filter(|(action, stroke)| base.stroke_of(*action) != *stroke)
                .collect();
            // Every changed action lets go of its base key, so a key moved
            // between two actions, or two swapped keys, read back whichever
            // comes first. A change onto a fixed key or a key another action
            // keeps is forgotten (its action takes its base key back), and
            // the rest are checked again until all fit.
            while let Some(refused) = refused_change::<B>(&base, &changes) {
                changes.remove(refused);
            }
            profile.changes = changes.into_iter().collect();
        }
        self.custom = kept;
        if let ProfileChoice::Custom(index) = self.active {
            self.active = moved
                .get(index)
                .copied()
                .flatten()
                .map_or_else(ProfileChoice::default, ProfileChoice::Custom);
        }
    }

    /// The `.fmkeys` text of `choice`: its name, base, and changed keys (a
    /// built-in profile exports as a copy of itself with no changes).
    #[must_use]
    pub fn export_text(&self, l: Locale, choice: ProfileChoice<B>) -> Option<String> {
        let profile = match choice {
            ProfileChoice::Builtin(base) => CustomProfile::new(self.name(l, choice), base),
            ProfileChoice::Custom(index) => self.custom.get(index)?.clone(),
        };
        let mut text = String::from("# FreeMix key profile\n");
        let single = Self {
            custom: vec![profile],
            ..Self::default()
        };
        for (key, value) in single.preference_entries() {
            let field = key.strip_prefix("keymap.custom.1.")?;
            text.push_str(field);
            text.push_str(" = ");
            text.push_str(&value);
            text.push('\n');
        }
        Some(text)
    }

    /// Adds the profile `.fmkeys` text describes as one of the operator's
    /// own and returns its choice. Unknown or unusable lines are skipped,
    /// as in the preferences file.
    ///
    /// # Errors
    ///
    /// [`KeyFileError::Full`] at [`MAX_CUSTOM_PROFILES`], or
    /// [`KeyFileError::Invalid`] for text too long or without a usable
    /// name.
    pub fn import_text(&mut self, text: &str) -> Result<ProfileChoice<B>, KeyFileError> {
        if self.custom.len() >= MAX_CUSTOM_PROFILES {
            return Err(KeyFileError::Full);
        }
        if text.len() > MAX_KEY_FILE_BYTES {
            return Err(KeyFileError::Invalid);
        }
        let mut read = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                read.apply_preference(&format!("{CUSTOM_PREFIX}1.{}", key.trim()), value.trim());
            }
        }
        read.finish_preferences();
        let profile = read.custom.pop().ok_or(KeyFileError::Invalid)?;
        self.custom.push(profile);
        Ok(ProfileChoice::Custom(self.custom.len() - 1))
    }

    /// Whether `key` is one of this module's preference keys.
    #[must_use]
    pub fn is_preference_key(key: &str) -> bool {
        key.starts_with(PREFIX)
    }
}

/// The first of `changes` (actions' keys other than `base`'s) that does
/// not fit: onto a fixed console key, or a key an action keeps from `base`
/// or an earlier change takes.
fn refused_change<B: ProfileBase>(
    base: &B::Keymap,
    changes: &[(ConsoleAction, Option<B::Stroke>)],
) -> Option<usize> {
    let mut keymap = base.clone();
    for (action, _) in changes {
        keymap.set_unchecked(*action, None);
    }
    for (index, (action, stroke)) in changes.iter().enumerate() {
        let Some(stroke) = stroke else {
            continue;
        };
        if ProfileKey::fixed_key(*stroke).is_some() || keymap.owner_of(*stroke).is_some() {
            return Some(index);
        }
        keymap.set_unchecked(*action, Some(*stroke));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_workflow::{ConsoleKey, HidTrigger, MidiControlKind, MidiTrigger};

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    enum TestBase {
        #[default]
        FreeMix,
        Vmix,
    }

    impl ProfileBase for TestBase {
        type Stroke = KeyStroke;
        type Keymap = ConsoleKeymap;

        fn token(self) -> &'static str {
            match self {
                Self::FreeMix => "freemix",
                Self::Vmix => "vmix",
            }
        }

        fn from_token(token: &str) -> Option<Self> {
            match token {
                "freemix" => Some(Self::FreeMix),
                "vmix" => Some(Self::Vmix),
                _ => None,
            }
        }

        fn title(self) -> Msg {
            match self {
                Self::FreeMix => Msg::KeyProfileFreeMix,
                Self::Vmix => Msg::KeyProfileVmix,
            }
        }

        fn keymap(self) -> Self::Keymap {
            match self {
                Self::FreeMix => ConsoleKeymap::freemix(),
                Self::Vmix => ConsoleKeymap::vmix(),
            }
        }
    }

    type Profiles = ConsoleKeyProfiles<TestBase>;
    type Choice = ProfileChoice<TestBase>;

    fn plain(key: ConsoleKey) -> KeyStroke {
        KeyStroke::plain(key)
    }

    #[test]
    fn custom_profiles_change_keys_within_the_rules() {
        let mut profiles = Profiles::default();
        assert_eq!(profiles.active(), Choice::Builtin(TestBase::FreeMix));
        let choice = profiles
            .add("Late show", Choice::Builtin(TestBase::Vmix))
            .unwrap();
        let Choice::Custom(index) = choice else {
            panic!("a custom profile");
        };
        assert!(profiles.choose(choice));
        assert_eq!(profiles.active_keymap(), TestBase::Vmix.keymap());

        profiles
            .set_key(
                index,
                ConsoleAction::Cut,
                Some(plain(ConsoleKey::Letter('X'))),
            )
            .unwrap();
        let keymap = profiles.active_keymap();
        assert_eq!(
            keymap.action(plain(ConsoleKey::Letter('X'))),
            Some(ConsoleAction::Cut)
        );
        assert_eq!(keymap.action(plain(ConsoleKey::Space)), None);
        assert!(profiles.custom()[index].changed(ConsoleAction::Cut));

        assert_eq!(
            profiles.set_key(
                index,
                ConsoleAction::Fade,
                Some(plain(ConsoleKey::Letter('X')))
            ),
            Err(KeyRefusal::Taken(ConsoleAction::Cut))
        );
        assert_eq!(
            profiles.set_key(
                index,
                ConsoleAction::Fade,
                Some(plain(ConsoleKey::Letter('T')))
            ),
            Err(KeyRefusal::Fixed("T"))
        );
        assert!(matches!(
            profiles.set_key(
                index,
                ConsoleAction::Fade,
                Some(plain(ConsoleKey::Function(1)))
            ),
            Err(KeyRefusal::Fixed(_))
        ));
        assert_eq!(
            profiles.set_key(9, ConsoleAction::Fade, None),
            Err(KeyRefusal::Missing)
        );

        profiles.set_key(index, ConsoleAction::CueGo, None).unwrap();
        assert_eq!(profiles.active_keymap().stroke(ConsoleAction::CueGo), None);
        profiles.reset_key(index, ConsoleAction::CueGo).unwrap();
        assert!(!profiles.custom()[index].changed(ConsoleAction::CueGo));
        profiles.reset_key(index, ConsoleAction::Cut).unwrap();
        assert_eq!(profiles.active_keymap(), TestBase::Vmix.keymap());

        assert!(
            profiles
                .add(" ", Choice::Builtin(TestBase::FreeMix))
                .is_none()
        );
        assert!(profiles.rename(index, "Early show"));
        assert!(!profiles.rename(index, "a\nb"));
        while profiles.custom().len() < MAX_CUSTOM_PROFILES {
            assert!(profiles.add("More", choice).is_some());
        }
        assert!(profiles.add("Too many", choice).is_none());

        assert!(profiles.remove(index));
        assert_eq!(profiles.active(), Choice::Builtin(TestBase::FreeMix));
        assert_eq!(profiles.custom().len(), MAX_CUSTOM_PROFILES - 1);
    }

    #[test]
    fn moved_and_swapped_keys_read_back() {
        let mut desk = Profiles::default();
        desk.add("Moved", Choice::Builtin(TestBase::Vmix)).unwrap();
        desk.set_key(0, ConsoleAction::Fade, Some(plain(ConsoleKey::Function(8))))
            .unwrap();
        desk.set_key(0, ConsoleAction::Cut, Some(plain(ConsoleKey::Enter)))
            .unwrap();
        let swap = |desk: &mut Profiles, action, key| {
            desk.set_key(0, action, Some(plain(key))).unwrap();
        };
        swap(
            &mut desk,
            ConsoleAction::Overlay(1),
            ConsoleKey::Function(7),
        );
        swap(
            &mut desk,
            ConsoleAction::Overlay(2),
            ConsoleKey::Function(9),
        );
        swap(
            &mut desk,
            ConsoleAction::Overlay(1),
            ConsoleKey::Function(10),
        );
        let mut read = Profiles::default();
        for (key, value) in desk.preference_entries() {
            assert!(read.apply_preference(&key, &value), "{key}");
        }
        read.finish_preferences();
        assert_eq!(read, desk);
        let text = desk
            .export_text(Locale::ENGLISH, Choice::Custom(0))
            .unwrap();
        let mut imported = Profiles::default();
        imported.import_text(&text).unwrap();
        assert_eq!(imported.custom()[0], desk.custom()[0]);
        let keymap = imported.keymap(Choice::Custom(0)).unwrap();
        assert_eq!(
            keymap.stroke(ConsoleAction::Cut),
            Some(plain(ConsoleKey::Enter))
        );
        assert_eq!(
            keymap.stroke(ConsoleAction::Overlay(1)),
            Some(plain(ConsoleKey::Function(10)))
        );
        assert_eq!(
            keymap.stroke(ConsoleAction::Overlay(2)),
            Some(plain(ConsoleKey::Function(9)))
        );
    }

    #[test]
    fn profiles_travel_through_key_files() {
        let l = Locale::ENGLISH;
        let mut desk = Profiles::default();
        let late = desk
            .add("Late show", Choice::Builtin(TestBase::Vmix))
            .unwrap();
        desk.set_key(
            0,
            ConsoleAction::Cut,
            Some(KeyStroke::command(ConsoleKey::Letter('K'))),
        )
        .unwrap();
        desk.set_key(0, ConsoleAction::CueGo, None).unwrap();
        let text = desk.export_text(l, late).unwrap();
        assert_eq!(
            text,
            "# FreeMix key profile\nname = Late show\nbase = vmix\ncut = Ctrl+K\ncue_go = none\n"
        );

        let mut other = Profiles::default();
        other
            .add("Mine", Choice::Builtin(TestBase::FreeMix))
            .unwrap();
        assert_eq!(other.import_text(&text), Ok(Choice::Custom(1)));
        assert_eq!(other.custom()[1], desk.custom()[0]);
        assert_eq!(other.active(), Choice::default());

        let vmix = desk
            .export_text(l, Choice::Builtin(TestBase::Vmix))
            .unwrap();
        assert_eq!(
            vmix,
            "# FreeMix key profile\nname = vMix style\nbase = vmix\n"
        );
        assert_eq!(desk.export_text(l, Choice::Custom(5)), None);

        let mut read = Profiles::default();
        let loose = "\n# hand edited\n  name =  Booth \nbase = vmix\nwarp = W\ncut = Shift+Ctrl+C\nfade = F8\n";
        assert_eq!(read.import_text(loose), Ok(Choice::Custom(0)));
        let booth = &read.custom()[0];
        assert_eq!(booth.name, "Booth");
        assert_eq!(booth.base, TestBase::Vmix);
        assert_eq!(
            booth.keymap().stroke(ConsoleAction::Fade),
            Some(plain(ConsoleKey::Function(8)))
        );

        let mut read = Profiles::default();
        assert_eq!(
            read.import_text("base = vmix\n"),
            Err(KeyFileError::Invalid)
        );
        let long = format!("name = Big\n#{}\n", "x".repeat(MAX_KEY_FILE_BYTES));
        assert_eq!(read.import_text(&long), Err(KeyFileError::Invalid));
        assert!(read.custom().is_empty());
        for _ in 0..MAX_CUSTOM_PROFILES {
            read.import_text(&text).unwrap();
        }
        assert_eq!(read.import_text(&text), Err(KeyFileError::Full));
        assert_eq!(read.custom().len(), MAX_CUSTOM_PROFILES);
    }

    #[test]
    fn profiles_round_trip_through_preference_lines() {
        let mut profiles = Profiles::default();
        assert!(profiles.preference_entries().is_empty());
        profiles
            .add("FreeMix copy", Choice::Builtin(TestBase::FreeMix))
            .unwrap();
        let late = profiles
            .add("Late show", Choice::Builtin(TestBase::Vmix))
            .unwrap();
        profiles
            .set_key(
                1,
                ConsoleAction::Cut,
                Some(KeyStroke::command(ConsoleKey::Letter('K'))),
            )
            .unwrap();
        profiles.set_key(1, ConsoleAction::CueGo, None).unwrap();
        assert!(profiles.choose(late));
        let entries = profiles.preference_entries();
        let lines: Vec<String> = entries
            .iter()
            .map(|(key, value)| format!("{key} = {value}"))
            .collect();
        assert_eq!(
            lines,
            [
                "keymap.profile = custom.2",
                "keymap.custom.1.name = FreeMix copy",
                "keymap.custom.1.base = freemix",
                "keymap.custom.2.name = Late show",
                "keymap.custom.2.base = vmix",
                "keymap.custom.2.cut = Ctrl+K",
                "keymap.custom.2.cue_go = none",
            ]
        );
        let mut read = Profiles::default();
        for (key, value) in entries.iter().rev() {
            assert!(read.apply_preference(key, value), "{key}");
        }
        read.finish_preferences();
        assert_eq!(read, profiles);

        let mut read = Profiles::default();
        for (key, value) in [
            ("keymap.profile", "custom.2"),
            ("keymap.custom.1.name", "Kept"),
            ("keymap.custom.1.base", "vmix"),
            ("keymap.custom.1.fade", "Space"),
            ("keymap.custom.1.cut", "T"),
            ("keymap.custom.2.base", "freemix"),
        ] {
            read.apply_preference(key, value);
        }
        for (key, value) in [
            ("keymap.profile", "lol"),
            ("keymap.custom.0.name", "Zero"),
            ("keymap.custom.9.name", "Nine"),
            ("keymap.custom.1.base", "obs"),
            ("keymap.custom.1.warp", "W"),
            ("keymap.custom.1.cut", "Shift+Ctrl+C"),
            ("keymap.other", "1"),
        ] {
            assert!(!read.apply_preference(key, value), "{key} = {value}");
        }
        read.finish_preferences();
        assert_eq!(read.custom().len(), 1);
        assert_eq!(read.custom()[0], CustomProfile::new("Kept", TestBase::Vmix));
        assert_eq!(read.active(), Choice::Builtin(TestBase::FreeMix));
    }

    #[test]
    fn key_profiles_window_opens_on_active_profile_and_resets_after_close() {
        let mut profiles = Profiles::default();
        let choice = profiles
            .add("Booth", Choice::Builtin(TestBase::Vmix))
            .unwrap();
        let mut window = KeyProfilesWindow::<TestBase>::default();
        assert!(!window.open);
        assert_eq!(window.selected, Choice::Builtin(TestBase::FreeMix));
        window.refusal = Some("old".into());
        window.capturing = Some(ConsoleAction::Cut);
        window.name = "stale".into();
        window.open(Locale::ENGLISH, &profiles);
        assert!(window.open);
        assert_eq!(window.selected, Choice::Builtin(TestBase::FreeMix));
        assert_eq!(window.capturing, None);
        assert_eq!(window.refusal, None);
        assert_eq!(window.name, "FreeMix");
        assert!(profiles.choose(choice));
        window.selected = choice;
        window.name = "Booth".into();
        window.capturing = Some(ConsoleAction::Fade);
        window.open(Locale::ENGLISH, &profiles);
        assert_eq!(window.selected, choice);
        assert_eq!(window.name, "Booth");
        assert_eq!(window.capturing, Some(ConsoleAction::Fade));
        window.close();
        assert!(!window.open);
        assert_eq!(window.capturing, None);
        window.open(Locale::ENGLISH, &profiles);
        assert_eq!(window.selected, choice);
        assert_eq!(window.name, "Booth");
    }

    #[test]
    fn preferences_include_midi_and_hid_bindings() {
        let mut profiles = Profiles::default();
        let pad = MidiTrigger::new(MidiControlKind::Note, 1, 60).unwrap();
        assert!(profiles.midi.bind(pad, ConsoleAction::Cut));
        let trigger = HidTrigger::new("X-keys", 59).unwrap();
        assert!(profiles.hid.bind(trigger, ConsoleAction::Fade));
        let entries = profiles.preference_entries();
        assert_eq!(entries.len(), 2);
        let mut read = Profiles::default();
        for (key, value) in entries {
            assert!(read.apply_preference(&key, &value), "{key}");
        }
        assert_eq!(read, profiles);
    }
}
