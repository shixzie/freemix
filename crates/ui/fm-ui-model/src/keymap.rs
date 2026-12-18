//! Toolkit-free console key chords, shortcut groups and cue-step keys.
//!
//! The console's window, output and cue chords are Ctrl+Shift chords
//! (Cmd+Shift on macOS) matched exactly so a chord never also fires a
//! neighbour that differs only by Shift or Alt. Cue list stepping reads
//! `,` and `.` from a logical key press, respecting the text the layout typed
//! and rejecting Ctrl, Alt, Cmd and Mac-Cmd modifiers.

use crate::cue_workflow::CueKey;
use crate::device_workflow::ConsoleKey;
use crate::i18n::Msg;

/// Key text of the Scripts window chord.
pub const SCRIPTS_SHORTCUT: &str = "Ctrl+Shift+S";
/// Key text of the `LiveLAN` window chord.
pub const LIVE_LAN_SHORTCUT: &str = "Ctrl+Shift+N";
/// Key text of the REC 1 start/stop chord.
pub const RECORD_SHORTCUT: &str = "Ctrl+Shift+R";
/// Key text of the start-all-streams chord.
pub const START_STREAMS_SHORTCUT: &str = "Ctrl+Shift+O";
/// Key text of the stop-all-streams chord.
pub const STOP_STREAMS_SHORTCUT: &str = "Ctrl+Shift+K";
/// Key text of the Cues panel's Arm GO chord.
pub const CUE_ARM_SHORTCUT: &str = "Ctrl+Shift+M";
/// Key text of the Cues panel's Disarm chord.
pub const CUE_DISARM_SHORTCUT: &str = "Ctrl+Shift+D";
/// Key text of the Cues panel's Stop chord.
pub const CUE_STOP_SHORTCUT: &str = "Ctrl+Shift+X";
/// Key text of the Cues panel's Reset chord.
pub const CUE_RESET_SHORTCUT: &str = "Ctrl+Shift+E";

/// Key text of the Preferences shortcut.
pub const PREFERENCES_SHORTCUT: &str = "Ctrl+,";
/// Key text of the UI scale shortcuts.
pub const UI_SCALE_SHORTCUT: &str = "Ctrl+= · Ctrl+-";
/// Key text of the UI scale reset shortcut.
pub const UI_SCALE_RESET_SHORTCUT: &str = "Ctrl+0";

/// A preference shortcut pressed during one frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreferenceKey {
    /// Ctrl+, opens or closes Preferences.
    TogglePreferences,
    /// Ctrl+= (or Ctrl++) enlarges the interface one preset.
    Larger,
    /// Ctrl+- reduces it one preset.
    Smaller,
    /// Ctrl+0 returns to 100 %.
    ResetScale,
}

/// Section of the keyboard shortcuts reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShortcutGroup {
    Switching,
    Transitions,
    Editing,
    InputBank,
    Cues,
    Output,
    Windows,
    Console,
}

impl ShortcutGroup {
    /// Every group in reference order.
    pub const ALL: [Self; 8] = [
        Self::Switching,
        Self::Transitions,
        Self::Editing,
        Self::InputBank,
        Self::Cues,
        Self::Output,
        Self::Windows,
        Self::Console,
    ];

    /// The group title in English, as the shortcuts reference and menu show.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Console => Msg::ShortcutGroupConsole.en(),
            Self::Switching => Msg::ShortcutGroupSwitching.en(),
            Self::Transitions => Msg::ShortcutGroupTransitions.en(),
            Self::Editing => Msg::ShortcutGroupEditing.en(),
            Self::InputBank => Msg::ShortcutGroupInputBank.en(),
            Self::Cues => Msg::ShortcutGroupCues.en(),
            Self::Output => Msg::ShortcutGroupOutput.en(),
            Self::Windows => Msg::ShortcutGroupWindows.en(),
        }
    }
}

/// A Ctrl+Shift chord handled by the console.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Chord {
    /// Opens or closes the Scripts window.
    Scripts,
    /// Opens or closes the `LiveLAN` window.
    LiveLan,
    /// Starts or stops recorder REC 1.
    Record,
    /// Starts every stopped stream destination.
    StartStreams,
    /// Stops every running stream destination.
    StopStreams,
    /// Arms a GO of the Cues panel's standby cue (RC-017).
    CueArm,
    /// Drops the Cues panel's armed GO.
    CueDisarm,
    /// Stops the Cues panel's list.
    CueStop,
    /// Resets the Cues panel's list.
    CueReset,
}

impl Chord {
    /// Every chord.
    pub const ALL: [Self; 9] = [
        Self::Scripts,
        Self::LiveLan,
        Self::Record,
        Self::StartStreams,
        Self::StopStreams,
        Self::CueArm,
        Self::CueDisarm,
        Self::CueStop,
        Self::CueReset,
    ];

    /// The letter held with Ctrl+Shift.
    #[must_use]
    pub const fn key(self) -> ConsoleKey {
        match self {
            Self::Scripts => ConsoleKey::Letter('S'),
            Self::LiveLan => ConsoleKey::Letter('N'),
            Self::Record => ConsoleKey::Letter('R'),
            Self::StartStreams => ConsoleKey::Letter('O'),
            Self::StopStreams => ConsoleKey::Letter('K'),
            Self::CueArm => ConsoleKey::Letter('M'),
            Self::CueDisarm => ConsoleKey::Letter('D'),
            Self::CueStop => ConsoleKey::Letter('X'),
            Self::CueReset => ConsoleKey::Letter('E'),
        }
    }

    /// The chord's key text, as the reference and hover help show it.
    #[must_use]
    pub const fn keys(self) -> &'static str {
        match self {
            Self::Scripts => SCRIPTS_SHORTCUT,
            Self::LiveLan => LIVE_LAN_SHORTCUT,
            Self::Record => RECORD_SHORTCUT,
            Self::StartStreams => START_STREAMS_SHORTCUT,
            Self::StopStreams => STOP_STREAMS_SHORTCUT,
            Self::CueArm => CUE_ARM_SHORTCUT,
            Self::CueDisarm => CUE_DISARM_SHORTCUT,
            Self::CueStop => CUE_STOP_SHORTCUT,
            Self::CueReset => CUE_RESET_SHORTCUT,
        }
    }

    /// The keyboard reference group that lists the chord.
    #[must_use]
    pub const fn group(self) -> ShortcutGroup {
        match self {
            Self::Scripts | Self::LiveLan => ShortcutGroup::Windows,
            Self::Record | Self::StartStreams | Self::StopStreams => ShortcutGroup::Output,
            Self::CueArm | Self::CueDisarm | Self::CueStop | Self::CueReset => ShortcutGroup::Cues,
        }
    }

    /// Whether the chord opens a window (else it drives an output or the
    /// Cues panel's list).
    #[must_use]
    pub const fn opens_window(self) -> bool {
        matches!(self.group(), ShortcutGroup::Windows)
    }
}

/// The modifier state of one console key press, independent of any toolkit.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent modifier flags
pub struct KeyModifiers {
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub mac_cmd: bool,
}

/// The chord a key press names: command+shift (Cmd+Shift on macOS) and one
/// of the chord letters, without Alt.
#[must_use]
pub fn chord(key: ConsoleKey, modifiers: KeyModifiers) -> Option<Chord> {
    if !(modifiers.command && modifiers.shift) || modifiers.alt {
        return None;
    }
    Chord::ALL.into_iter().find(|chord| chord.key() == key)
}

/// Maps a key press to its preference shortcut: command (Cmd on macOS) and
/// no Alt.
#[must_use]
pub fn preference_key(key: ConsoleKey, modifiers: KeyModifiers) -> Option<PreferenceKey> {
    if !modifiers.command || modifiers.alt {
        return None;
    }
    match key {
        ConsoleKey::Comma => Some(PreferenceKey::TogglePreferences),
        ConsoleKey::Equals | ConsoleKey::Plus => Some(PreferenceKey::Larger),
        ConsoleKey::Minus => Some(PreferenceKey::Smaller),
        ConsoleKey::Digit(0) => Some(PreferenceKey::ResetScale),
        _ => None,
    }
}

/// Whether a key press toggles the keyboard reference: `?` (any Shift
/// state, so it works on layouts where `?` needs Shift) or a bare F1.
#[must_use]
pub fn help_key(key: ConsoleKey, modifiers: KeyModifiers) -> bool {
    let plain = !(modifiers.ctrl || modifiers.alt || modifiers.command || modifiers.mac_cmd);
    match key {
        ConsoleKey::Questionmark => plain,
        ConsoleKey::Function(1) => plain && !modifiers.shift,
        _ => false,
    }
}

/// The cue step a press of `key` names: `,` steps the Cues panel's standby
/// back and `.` forward (RC-017), whatever keys the layout types with.
///
/// A press counts when its `typed` text is the punctuation itself, or,
/// without typed text, when Shift is not held. Ctrl, Alt, Cmd and Mac-Cmd
/// never count.
#[must_use]
pub fn cue_step_key(
    key: ConsoleKey,
    modifiers: KeyModifiers,
    typed: Option<&str>,
) -> Option<CueKey> {
    let (step, punctuation) = match key {
        ConsoleKey::Comma => (CueKey::Previous, ","),
        ConsoleKey::Period => (CueKey::Next, "."),
        _ => return None,
    };
    if modifiers.ctrl || modifiers.alt || modifiers.command || modifiers.mac_cmd {
        return None;
    }
    let produced = typed.map_or(!modifiers.shift, |typed| typed == punctuation);
    produced.then_some(step)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(command: bool, shift: bool, alt: bool) -> KeyModifiers {
        KeyModifiers {
            command,
            shift,
            alt,
            ctrl: false,
            mac_cmd: false,
        }
    }

    #[test]
    fn chords_name_their_keys_groups_and_window_actions() {
        assert_eq!(Chord::Scripts.key(), ConsoleKey::Letter('S'));
        assert_eq!(Chord::ALL.len(), 9);
        for wanted in Chord::ALL {
            assert_eq!(chord(wanted.key(), press(true, true, false)), Some(wanted));
            assert_eq!(chord(wanted.key(), press(true, false, false)), None);
            assert_eq!(chord(wanted.key(), press(false, true, false)), None);
            assert_eq!(chord(wanted.key(), press(true, true, true)), None);
            assert_eq!(chord(wanted.key(), KeyModifiers::default()), None);
            assert_eq!(
                wanted.opens_window(),
                wanted.group() == ShortcutGroup::Windows
            );
        }
        assert_eq!(
            chord(ConsoleKey::Letter('Z'), press(true, true, false)),
            None
        );
        assert_eq!(ShortcutGroup::ALL.len(), 8);
        assert_eq!(ShortcutGroup::Switching.title(), "Switching");
        assert_eq!(ShortcutGroup::Console.title(), "Console");
        assert_eq!(Chord::Record.keys(), RECORD_SHORTCUT);
    }

    #[test]
    fn cue_step_keys_follow_the_typed_character_and_reject_modifiers() {
        let shift = KeyModifiers {
            shift: true,
            ..KeyModifiers::default()
        };
        assert_eq!(
            cue_step_key(ConsoleKey::Comma, KeyModifiers::default(), None),
            Some(CueKey::Previous)
        );
        assert_eq!(
            cue_step_key(ConsoleKey::Period, KeyModifiers::default(), None),
            Some(CueKey::Next)
        );
        assert_eq!(
            cue_step_key(ConsoleKey::Comma, KeyModifiers::default(), Some(",")),
            Some(CueKey::Previous)
        );
        assert_eq!(
            cue_step_key(ConsoleKey::Period, KeyModifiers::default(), Some(".")),
            Some(CueKey::Next)
        );
        assert_eq!(
            cue_step_key(ConsoleKey::Period, shift, Some(".")),
            Some(CueKey::Next)
        );
        assert_eq!(cue_step_key(ConsoleKey::Period, shift, Some(">")), None);
        assert_eq!(cue_step_key(ConsoleKey::Period, shift, None), None);
        assert_eq!(
            cue_step_key(ConsoleKey::Period, KeyModifiers::default(), Some(":")),
            None
        );
        for modifiers in [
            KeyModifiers {
                command: true,
                ..KeyModifiers::default()
            },
            KeyModifiers {
                ctrl: true,
                ..KeyModifiers::default()
            },
            KeyModifiers {
                alt: true,
                ..KeyModifiers::default()
            },
            KeyModifiers {
                mac_cmd: true,
                ..KeyModifiers::default()
            },
        ] {
            assert_eq!(cue_step_key(ConsoleKey::Period, modifiers, Some(".")), None);
        }
        assert_eq!(
            cue_step_key(ConsoleKey::Letter('G'), KeyModifiers::default(), Some(".")),
            None
        );
    }

    #[test]
    fn preference_and_help_keys_require_their_modifiers() {
        let command = KeyModifiers {
            command: true,
            ..KeyModifiers::default()
        };
        assert_eq!(
            preference_key(ConsoleKey::Comma, command),
            Some(PreferenceKey::TogglePreferences)
        );
        assert_eq!(
            preference_key(ConsoleKey::Equals, command),
            Some(PreferenceKey::Larger)
        );
        assert_eq!(
            preference_key(ConsoleKey::Plus, command),
            Some(PreferenceKey::Larger)
        );
        assert_eq!(
            preference_key(ConsoleKey::Minus, command),
            Some(PreferenceKey::Smaller)
        );
        assert_eq!(
            preference_key(ConsoleKey::Digit(0), command),
            Some(PreferenceKey::ResetScale)
        );
        assert_eq!(
            preference_key(ConsoleKey::Comma, KeyModifiers::default()),
            None
        );
        assert_eq!(
            preference_key(ConsoleKey::Minus, KeyModifiers::default()),
            None
        );
        assert_eq!(
            preference_key(
                ConsoleKey::Digit(0),
                KeyModifiers {
                    alt: true,
                    ..command
                }
            ),
            None
        );

        assert!(help_key(ConsoleKey::Questionmark, KeyModifiers::default()));
        assert!(help_key(
            ConsoleKey::Questionmark,
            KeyModifiers {
                shift: true,
                ..KeyModifiers::default()
            }
        ));
        assert!(help_key(ConsoleKey::Function(1), KeyModifiers::default()));
        assert!(!help_key(
            ConsoleKey::Function(1),
            KeyModifiers {
                shift: true,
                ..KeyModifiers::default()
            }
        ));
        assert!(!help_key(
            ConsoleKey::Questionmark,
            KeyModifiers {
                ctrl: true,
                ..KeyModifiers::default()
            }
        ));
        assert!(!help_key(ConsoleKey::Letter('G'), KeyModifiers::default()));
    }
}
