//! Console key profiles (RC-004): which keys drive the console's switching,
//! transition, overlay, replay, and cue actions on this console.
//!
//! The console's own keys come in profiles. Two are built in: **`FreeMix`**
//! (the keys the console always had: `1`–`8` to Preview, `C` Cut, `F` Fade,
//! `B` Fade to Black, `F5`–`F8` the favourite transitions, `G` the cue GO)
//! and **vMix style**, which follows the layout vMix operators commonly give
//! vMix's shortcut functions: `1`–`9` `PreviewInput`, `Ctrl+1`–`9`
//! `ActiveInput` (straight to Program on a cut), `Alt+1`–`9` `QuickPlay`
//! (straight to Program on the Fade), `Space` `Cut`, `Enter` `Fade`,
//! `Ctrl+B` `FadeToBlack`, `Ctrl+F1`–`F4` `Transition1`–`4`, `F9`–`F12`
//! `OverlayInput1`–`4` (the Preview input on the overlay, or off while
//! on), and `I`, `O`, and `E` `ReplayMarkIn`, `ReplayMarkOut`, and the
//! capture of the marked event. The `FreeMix` profile leaves the overlay
//! and replay actions without a key. (vMix
//! itself ships no fixed key map; its keys are whatever the operator binds
//! in its Shortcuts settings.) An operator may make up to
//! [`MAX_CUSTOM_PROFILES`] profiles of their own, each a copy of a built-in
//! one with any action given another key or none, and choose which profile
//! the console answers.
//!
//! A profile names at most one key per action and never one key for two
//! actions. The keys outside every profile stay fixed: help, preferences,
//! the window and output chords, undo and redo, the T-bar keys, the cue
//! step keys `,` and `.`, and Tab; a profile cannot take them. `Space` and
//! `Enter` press the focused control while one has keyboard focus, and
//! reach a profile's action only while none does. A project shortcut's key
//! never shadows a key the active profile uses (see
//! [`crate::user_shortcuts`]).
//!
//! Profiles are console preferences, saved with the others and never sent
//! to the daemon:
//!
//! ```text
//! keymap.profile = freemix | vmix | custom.<n>
//! keymap.custom.<n>.name = Late show
//! keymap.custom.<n>.base = vmix
//! keymap.custom.<n>.<action> = Ctrl+Shift+F9 | none
//! ```
//!
//! A profile also travels as a `.fmkeys` file of the same lines without
//! the `keymap.custom.<n>.` prefix (`name = …`, `base = …`, one line per
//! changed action), so an operator carries their keys to another console.
//!
//! where `<n>` is the custom profile's position from 1 and `<action>` an
//! [`ConsoleAction::token`] (`preview.3`, `take.3`, `quick_play.3`, `cut`,
//! `fade`, `fade_to_black`, `favorite.2`, `overlay.1`, `cue_go`,
//! `replay_mark_in`, `replay_mark_out`, `replay_capture`); only the actions
//! whose key differs from the base profile are written.

use egui::{Key, Modifiers};
use fm_ui_model::device_workflow::{self, ConsoleKey, KeyStroke};
use fm_ui_model::key_profiles::{ProfileBase, ProfileKey, ProfileKeymap};

use crate::l10n::{Locale, Msg};

pub use fm_ui_model::device_workflow::ConsoleAction;
#[cfg(test)]
pub(crate) use fm_ui_model::device_workflow::{NUMBERED_INPUTS, REPLAY_ANGLES, REPLAY_PLAY_SPEEDS};
pub use fm_ui_model::key_profiles::{
    KeyFileError, KeyRefusal, MAX_CUSTOM_PROFILES, MAX_KEY_FILE_BYTES, MAX_PROFILE_NAME_BYTES,
    profile_name_is_valid,
};

/// The model key for an egui key, when the console profiles know it.
fn model_key(key: Key) -> Option<ConsoleKey> {
    ConsoleKey::from_name(key.name())
}

/// The egui key for a model key, when egui names it.
fn egui_key(key: ConsoleKey) -> Option<Key> {
    if key.is_mouse() {
        return None;
    }
    Key::from_name(&key.name())
}

/// Converts an egui stroke to the shared model stroke.
fn model_stroke(stroke: ConsoleStroke) -> Option<KeyStroke> {
    Some(KeyStroke {
        key: model_key(stroke.key)?,
        command: stroke.command,
        shift: stroke.shift,
        alt: stroke.alt,
    })
}

/// Converts a shared model stroke to the egui stroke.
fn egui_stroke(stroke: KeyStroke) -> Option<ConsoleStroke> {
    Some(ConsoleStroke {
        key: egui_key(stroke.key)?,
        command: stroke.command,
        shift: stroke.shift,
        alt: stroke.alt,
    })
}

/// The fixed console key a profile stroke would take, delegated to the model
/// for the keys it represents.
fn fixed_console_key(stroke: ConsoleStroke) -> Option<&'static str> {
    match model_stroke(stroke) {
        Some(stroke) => device_workflow::fixed_console_key(stroke),
        None => crate::user_shortcuts::fixed_console_key(stroke),
    }
}

/// Builds the lookup model for a binding list when all its keys are
/// representable in the shared model and valid.
fn model_from_bindings(
    bindings: &[(ConsoleAction, ConsoleStroke)],
) -> Option<device_workflow::ConsoleKeymap> {
    let mut converted = Vec::with_capacity(bindings.len());
    for (action, stroke) in bindings {
        converted.push((*action, model_stroke(*stroke)?));
    }
    device_workflow::ConsoleKeymap::from_bindings(converted).ok()
}

/// One key press: a key with Ctrl (Cmd on macOS), Shift, and Alt held
/// exactly as given.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ConsoleStroke {
    pub key: Key,
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
}

impl ConsoleStroke {
    /// `key` alone.
    #[must_use]
    pub const fn plain(key: Key) -> Self {
        Self {
            key,
            command: false,
            shift: false,
            alt: false,
        }
    }

    /// `key` with Ctrl (Cmd on macOS).
    #[must_use]
    pub const fn command(key: Key) -> Self {
        Self {
            command: true,
            ..Self::plain(key)
        }
    }

    /// `key` with Shift.
    #[must_use]
    pub const fn shift(key: Key) -> Self {
        Self {
            shift: true,
            ..Self::plain(key)
        }
    }

    /// `key` with Alt.
    #[must_use]
    pub const fn alt(key: Key) -> Self {
        Self {
            alt: true,
            ..Self::plain(key)
        }
    }

    /// The modifiers a press must hold, matched exactly.
    #[must_use]
    pub const fn modifiers(self) -> Modifiers {
        Modifiers {
            alt: self.alt,
            ctrl: false,
            shift: self.shift,
            mac_cmd: false,
            command: self.command,
        }
    }

    /// Whether a press of `key` with `pressed` modifiers is this stroke.
    #[must_use]
    pub fn matches(self, key: Key, pressed: Modifiers) -> bool {
        key == self.key && pressed.matches_exact(self.modifiers())
    }

    /// `Ctrl+Shift+Alt+F9`: the stroke as the console writes a key.
    #[must_use]
    pub fn text(self) -> String {
        model_stroke(self).map_or_else(
            || {
                device_workflow::key_stroke_text(
                    self.key.name(),
                    self.command,
                    self.shift,
                    self.alt,
                )
            },
            KeyStroke::text,
        )
    }

    /// Parses [`Self::text`]: modifiers in that order, then a key name.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(stroke) = KeyStroke::parse(text).and_then(egui_stroke) {
            return Some(stroke);
        }
        let (name, command, shift, alt) = device_workflow::parse_key_stroke(text)?;
        let key = Key::from_name(&name)?;
        (device_workflow::key_stroke_text(key.name(), command, shift, alt) == text).then_some(
            Self {
                key,
                command,
                shift,
                alt,
            },
        )
    }

    /// Whether the stroke presses the focused control while one has
    /// keyboard focus (Space and Enter alone).
    #[must_use]
    pub const fn presses_focus(self) -> bool {
        matches!(self.key, Key::Space | Key::Enter) && !self.command && !self.shift && !self.alt
    }
}

impl ProfileKey for ConsoleStroke {
    fn parse_key(text: &str) -> Option<Self> {
        ConsoleStroke::parse(text)
    }

    fn key_text(self) -> String {
        ConsoleStroke::text(self)
    }

    fn fixed_key(self) -> Option<&'static str> {
        fixed_console_key(self)
    }
}

/// A profile that ships with the console.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum BuiltinProfile {
    /// The console's own keys.
    #[default]
    FreeMix,
    /// The layout vMix operators commonly give vMix's shortcut functions.
    Vmix,
}

impl BuiltinProfile {
    pub const ALL: [Self; 2] = [Self::FreeMix, Self::Vmix];

    /// The profile's name in the preferences file.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::FreeMix => "freemix",
            Self::Vmix => "vmix",
        }
    }

    /// Parses [`Self::token`].
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|profile| profile.token() == token)
    }

    /// The profile's name.
    #[must_use]
    pub const fn title(self) -> Msg {
        match self {
            Self::FreeMix => Msg::KeyProfileFreeMix,
            Self::Vmix => Msg::KeyProfileVmix,
        }
    }

    /// What the profile is, for hover help.
    #[must_use]
    pub const fn hover(self) -> Msg {
        match self {
            Self::FreeMix => Msg::KeyProfileFreeMixHover,
            Self::Vmix => Msg::KeyProfileVmixHover,
        }
    }

    /// The profile's keys.
    #[must_use]
    pub fn keymap(self) -> ConsoleKeymap {
        builtin_keymap(self)
    }
}

/// The shell keymap of a built-in profile.
fn builtin_keymap(profile: BuiltinProfile) -> ConsoleKeymap {
    ConsoleKeymap::from_model(match profile {
        BuiltinProfile::FreeMix => device_workflow::ConsoleKeymap::freemix(),
        BuiltinProfile::Vmix => device_workflow::ConsoleKeymap::vmix(),
    })
}

impl ProfileBase for BuiltinProfile {
    type Stroke = ConsoleStroke;
    type Keymap = ConsoleKeymap;

    fn token(self) -> &'static str {
        match self {
            Self::FreeMix => "freemix",
            Self::Vmix => "vmix",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|profile| BuiltinProfile::token(*profile) == token)
    }

    fn title(self) -> Msg {
        match self {
            Self::FreeMix => Msg::KeyProfileFreeMix,
            Self::Vmix => Msg::KeyProfileVmix,
        }
    }

    fn keymap(self) -> Self::Keymap {
        builtin_keymap(self)
    }
}

/// The keys one profile gives the console's actions.
#[derive(Clone, Debug)]
pub struct ConsoleKeymap {
    /// At most one key per action and one action per key, in
    /// [`ConsoleAction::all`] order.
    bindings: Vec<(ConsoleAction, ConsoleStroke)>,
    /// The shared model's keymap when `bindings` is valid and representable.
    model: Option<device_workflow::ConsoleKeymap>,
}

impl PartialEq for ConsoleKeymap {
    fn eq(&self, other: &Self) -> bool {
        self.bindings == other.bindings
    }
}

impl Eq for ConsoleKeymap {}

/// The `FreeMix` profile's keys, shared.
pub(crate) fn freemix() -> &'static ConsoleKeymap {
    static FREEMIX: std::sync::LazyLock<ConsoleKeymap> =
        std::sync::LazyLock::new(|| BuiltinProfile::FreeMix.keymap());
    &FREEMIX
}

impl Default for ConsoleKeymap {
    fn default() -> Self {
        BuiltinProfile::FreeMix.keymap()
    }
}

/// The model stroke for an egui key press, preserving the exact modifier
/// matching of [`ConsoleStroke::matches`].
fn pressed_stroke(key: Key, pressed: Modifiers) -> Option<KeyStroke> {
    if !pressed.command && pressed.ctrl {
        return None;
    }
    Some(KeyStroke {
        key: model_key(key)?,
        command: pressed.command,
        shift: pressed.shift,
        alt: pressed.alt,
    })
}

impl ConsoleKeymap {
    fn from_model(model: device_workflow::ConsoleKeymap) -> Self {
        let mut bindings = Vec::with_capacity(model.bindings().len());
        for (action, stroke) in model.bindings() {
            if let Some(stroke) = egui_stroke(*stroke) {
                bindings.push((*action, stroke));
            }
        }
        Self {
            bindings,
            model: Some(model),
        }
    }

    /// The action a press of `key` with `pressed` modifiers fires, if any.
    #[must_use]
    pub fn action(&self, key: Key, pressed: Modifiers) -> Option<ConsoleAction> {
        if let Some(model) = &self.model {
            return model.action(pressed_stroke(key, pressed)?);
        }
        self.bindings
            .iter()
            .find(|(_, stroke)| stroke.matches(key, pressed))
            .map(|(action, _)| *action)
    }

    /// The key of `action`, if the profile gives it one.
    #[must_use]
    pub fn stroke(&self, action: ConsoleAction) -> Option<ConsoleStroke> {
        if let Some(model) = &self.model {
            return model.stroke(action).and_then(egui_stroke);
        }
        self.bindings
            .iter()
            .find(|(bound, _)| *bound == action)
            .map(|(_, stroke)| *stroke)
    }

    /// Every action with a key, in [`ConsoleAction::all`] order.
    #[must_use]
    pub fn bindings(&self) -> &[(ConsoleAction, ConsoleStroke)] {
        &self.bindings
    }

    /// The action already on `stroke`, if one is.
    #[must_use]
    pub fn owner(&self, stroke: ConsoleStroke) -> Option<ConsoleAction> {
        if let Some(model) = &self.model {
            return model.owner(model_stroke(stroke)?);
        }
        self.bindings
            .iter()
            .find(|(_, bound)| *bound == stroke)
            .map(|(action, _)| *action)
    }

    /// `action`'s description with its key, as hover help writes a key
    /// (`Cut  [C]`), or alone when the profile gives it none.
    #[must_use]
    pub fn hint(&self, l: Locale, text: &str, action: ConsoleAction) -> String {
        self.stroke(action).map_or_else(
            || text.to_owned(),
            |stroke| crate::l10n::with_key(l, text, &stroke.text()),
        )
    }

    /// Gives `action` the key `stroke` (or none), as the profile editor
    /// does; the caller has checked the key is free.
    fn set(&mut self, action: ConsoleAction, stroke: Option<ConsoleStroke>) {
        self.bindings.retain(|(bound, _)| *bound != action);
        if let Some(stroke) = stroke {
            self.bindings.push((action, stroke));
        }
        self.sort();
        self.model = model_from_bindings(&self.bindings);
    }

    /// Puts the bindings in [`ConsoleAction::all`] order.
    fn sort(&mut self) {
        let order = ConsoleAction::all();
        self.bindings.sort_by_key(|(bound, _)| {
            order
                .iter()
                .position(|action| action == bound)
                .unwrap_or(usize::MAX)
        });
    }

    /// [`Self::reference_rows`] of the actions the reference lists under
    /// `group`.
    #[must_use]
    pub(crate) fn reference_rows_in(
        &self,
        l: Locale,
        group: crate::ShortcutGroup,
    ) -> Vec<(String, String)> {
        let bindings: Vec<_> = self
            .bindings
            .iter()
            .filter(|(action, _)| action_group(*action) == group)
            .copied()
            .collect();
        reference_rows_of(&bindings, l)
    }

    /// The reference rows of these keys: a run of numbered actions on keys
    /// with the same modifiers and consecutive digits reads `1 – 9` beside
    /// one description, every other bound action its own row. Each row is
    /// `(keys, action)`.
    #[must_use]
    pub fn reference_rows(&self, l: Locale) -> Vec<(String, String)> {
        reference_rows_of(&self.bindings, l)
    }
}

impl ProfileKeymap<ConsoleStroke> for ConsoleKeymap {
    fn stroke_of(&self, action: ConsoleAction) -> Option<ConsoleStroke> {
        ConsoleKeymap::stroke(self, action)
    }

    fn owner_of(&self, stroke: ConsoleStroke) -> Option<ConsoleAction> {
        ConsoleKeymap::owner(self, stroke)
    }

    fn set_unchecked(&mut self, action: ConsoleAction, stroke: Option<ConsoleStroke>) {
        ConsoleKeymap::set(self, action, stroke);
    }

    fn check_change(
        &self,
        action: ConsoleAction,
        stroke: Option<ConsoleStroke>,
    ) -> Result<(), KeyRefusal> {
        check_key_change(self, action, stroke)
    }
}

/// The reference rows of `bindings`.
fn reference_rows_of(
    bindings: &[(ConsoleAction, ConsoleStroke)],
    l: Locale,
) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let mut index = 0;
    while index < bindings.len() {
        let (action, stroke) = bindings[index];
        let run = bindings[index..]
            .iter()
            .enumerate()
            .take_while(|(offset, (next, next_stroke))| {
                let offset = u8::try_from(*offset).unwrap_or(u8::MAX);
                same_kind(action, *next, offset)
                    && digit_of(next_stroke.key)
                        .zip(digit_of(stroke.key))
                        .is_some_and(|(next, first)| next == first.saturating_add(offset))
                    && ConsoleStroke {
                        key: stroke.key,
                        ..*next_stroke
                    } == stroke
            })
            .count()
            .max(1);
        if run >= 3 {
            let (_, last) = bindings[index + run - 1];
            rows.push((
                format!("{} – {}", stroke.text(), last.key.name()),
                run_label(l, action),
            ));
        } else {
            for (action, stroke) in &bindings[index..index + run] {
                rows.push((stroke.text(), action.label(l)));
            }
        }
        index += run;
    }
    rows
}

/// The keyboard reference group that lists `action`.
const fn action_group(action: ConsoleAction) -> crate::ShortcutGroup {
    match action {
        ConsoleAction::Preview(_)
        | ConsoleAction::Take(_)
        | ConsoleAction::QuickPlay(_)
        | ConsoleAction::Cut
        | ConsoleAction::Overlay(_)
        | ConsoleAction::SlideNext
        | ConsoleAction::SlidePrevious => crate::ShortcutGroup::Switching,
        ConsoleAction::Fade | ConsoleAction::FadeToBlack | ConsoleAction::Favorite(_) => {
            crate::ShortcutGroup::Transitions
        }
        ConsoleAction::CueGo => crate::ShortcutGroup::Cues,
        ConsoleAction::ReplayMarkIn
        | ConsoleAction::ReplayMarkOut
        | ConsoleAction::ReplayCapture
        | ConsoleAction::ReplayPlayPause
        | ConsoleAction::ReplayStepBack
        | ConsoleAction::ReplayStepForward
        | ConsoleAction::ReplayShuttleBack
        | ConsoleAction::ReplayShuttleForward
        | ConsoleAction::ReplayPlayPauseB
        | ConsoleAction::ReplayStepBackB
        | ConsoleAction::ReplayStepForwardB
        | ConsoleAction::ReplayShuttleBackB
        | ConsoleAction::ReplayShuttleForwardB
        | ConsoleAction::ReplayLive
        | ConsoleAction::ReplayLiveB
        | ConsoleAction::ReplayAngle(_)
        | ConsoleAction::ReplayAngleB(_)
        | ConsoleAction::ReplayPlaySpeed(_)
        | ConsoleAction::ReplayPlaySpeedB(_) => crate::ShortcutGroup::Output,
    }
}

/// Whether `next` is the action `offset` places after `first` in the same
/// numbered family.
fn same_kind(first: ConsoleAction, next: ConsoleAction, offset: u8) -> bool {
    let step = |a: u8, b: u8| a.checked_add(offset) == Some(b);
    match (first, next) {
        (ConsoleAction::Preview(a), ConsoleAction::Preview(b))
        | (ConsoleAction::Take(a), ConsoleAction::Take(b))
        | (ConsoleAction::QuickPlay(a), ConsoleAction::QuickPlay(b))
        | (ConsoleAction::Favorite(a), ConsoleAction::Favorite(b))
        | (ConsoleAction::Overlay(a), ConsoleAction::Overlay(b)) => step(a, b),
        _ => offset == 0 && first == next,
    }
}

/// The digit or function-key number a key names.
const fn digit_of(key: Key) -> Option<u8> {
    Some(match key {
        Key::Num0 => 0,
        Key::Num1 | Key::F1 => 1,
        Key::Num2 | Key::F2 => 2,
        Key::Num3 | Key::F3 => 3,
        Key::Num4 | Key::F4 => 4,
        Key::Num5 | Key::F5 => 5,
        Key::Num6 | Key::F6 => 6,
        Key::Num7 | Key::F7 => 7,
        Key::Num8 | Key::F8 => 8,
        Key::Num9 | Key::F9 => 9,
        Key::F10 => 10,
        Key::F11 => 11,
        Key::F12 => 12,
        _ => return None,
    })
}

/// The description of a run of numbered actions.
fn run_label(l: Locale, action: ConsoleAction) -> String {
    l.text(match action {
        ConsoleAction::Preview(_) => Msg::ConsoleActionPreviewRun,
        ConsoleAction::Take(_) => Msg::ConsoleActionTakeRun,
        ConsoleAction::QuickPlay(_) => Msg::ConsoleActionQuickPlayRun,
        ConsoleAction::Overlay(_) => Msg::ConsoleActionOverlayRun,
        _ => Msg::ShortcutFavorite,
    })
    .to_owned()
}

/// Validates a key change against the profile's current keymap, using the
/// shared model when its key set can represent every stroke.
fn check_key_change(
    current: &ConsoleKeymap,
    action: ConsoleAction,
    stroke: Option<ConsoleStroke>,
) -> Result<(), KeyRefusal> {
    let Some(stroke) = stroke else {
        if let Some(model) = &current.model {
            let mut model = model.clone();
            model.set_key(action, None).map_err(KeyRefusal::from)?;
        }
        return Ok(());
    };
    if let Some(model) = &current.model
        && let Some(converted) = model_stroke(stroke)
    {
        let mut model = model.clone();
        model
            .set_key(action, Some(converted))
            .map_err(KeyRefusal::from)?;
        return Ok(());
    }
    if let Some(keys) = fixed_console_key(stroke) {
        return Err(KeyRefusal::Fixed(keys));
    }
    if let Some(owner) = current.owner(stroke).filter(|owner| *owner != action) {
        return Err(KeyRefusal::Taken(owner));
    }
    Ok(())
}

/// The profile the console answers.
pub type ProfileChoice = fm_ui_model::key_profiles::ProfileChoice<BuiltinProfile>;
/// One profile of the operator's own.
pub type CustomProfile = fm_ui_model::key_profiles::CustomProfile<BuiltinProfile>;
/// The console's profiles: the built-in ones, the operator's, and which one
/// the console answers.
pub type ConsoleKeyProfiles = fm_ui_model::key_profiles::ConsoleKeyProfiles<BuiltinProfile>;

#[cfg(test)]
mod tests;
