//! HID controller bindings (RC-005): X-keys and similar HID button panels
//! drive the same console actions the key profiles and MIDI bindings do, on
//! this console only.
//!
//! A trigger is one device's Linux input key code; the daemon-side reader
//! ([`crate::hid`]) hands the console a press or release for each one. The
//! bindings are console preferences, saved with the key profiles:
//!
//! ```text
//! keymap.hid.9:X-keys-18.59 = replay_play_pause
//! ```
//!
//! where `<9>` is the device name's UTF-8 byte length, `X-keys-18` is the
//! device name from `/sys/class/input/*/device/name`, and `59` is the input
//! key code (Linux's `KEY_F1`). The value is a
//! [`crate::console_keymap::ConsoleAction::token`].

#[cfg(test)]
use fm_ui_model::device_workflow::MAX_HID_DEVICE_BYTES;
pub use fm_ui_model::device_workflow::{HidBindings, HidInput, HidTrigger, MAX_HID_BINDINGS};

#[cfg(test)]
use crate::console_keymap::ConsoleAction;

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(device: &str, code: u16) -> HidTrigger {
        HidTrigger::new(device, code).unwrap()
    }

    #[test]
    fn triggers_are_bounded_and_round_trip_their_tokens() {
        assert_eq!(HidTrigger::new("", 59), None);
        assert_eq!(HidTrigger::new("  ", 59), None);
        assert_eq!(
            HidTrigger::new("d".repeat(MAX_HID_DEVICE_BYTES + 1), 59),
            None
        );
        let value = trigger("X-keys-18", 59);
        assert_eq!(value.token(), "9:X-keys-18.59");
        assert_eq!(HidTrigger::from_token(&value.token()), Some(value));
        assert_eq!(
            HidTrigger::from_token("10:X-keys-18.59"),
            None,
            "the length must match"
        );
        assert_eq!(HidTrigger::from_token("9:X-keys-18"), None);
        assert_eq!(HidTrigger::from_token("0:.59"), None);
    }

    #[test]
    fn bindings_round_trip_preferences_and_are_exclusive_per_action() {
        let mut bindings = HidBindings::default();
        assert!(bindings.bind(trigger("X-keys-18", 59), ConsoleAction::ReplayPlayPause));
        assert!(bindings.bind(trigger("X-keys-18", 60), ConsoleAction::Cut));
        let entries = bindings.preference_entries();
        assert_eq!(
            entries,
            [
                (
                    "keymap.hid.9:X-keys-18.59".to_owned(),
                    "replay_play_pause".to_owned()
                ),
                ("keymap.hid.9:X-keys-18.60".to_owned(), "cut".to_owned()),
            ]
        );
        let mut read = HidBindings::default();
        for (key, value) in &entries {
            assert!(read.apply_preference(key, value), "{key}");
        }
        assert_eq!(read, bindings);
        // Rebinding an action drops its old trigger.
        assert!(bindings.bind(trigger("X-keys-18", 61), ConsoleAction::Cut));
        assert_eq!(
            bindings.trigger_of(ConsoleAction::Cut),
            Some(&trigger("X-keys-18", 61))
        );
        assert!(bindings.unbind(ConsoleAction::Cut));
        assert!(!bindings.unbind(ConsoleAction::Cut));
        assert!(!read.apply_preference("keymap.hid.bad", "cut"));
        assert!(!read.apply_preference("keymap.midi.note.1.60", "cut"));
    }

    #[test]
    fn presses_fire_once_until_released() {
        let value = trigger("X-keys-18", 59);
        let mut bindings = HidBindings::default();
        let press = HidInput {
            trigger: value.clone(),
            pressed: true,
        };
        assert_eq!(
            bindings.presses(std::slice::from_ref(&press)),
            std::slice::from_ref(&value)
        );
        assert_eq!(bindings.presses(std::slice::from_ref(&press)), []);
        assert_eq!(
            bindings.presses(&[HidInput {
                trigger: value.clone(),
                pressed: false
            }]),
            []
        );
        assert_eq!(bindings.presses(&[press]), [value]);
    }
}
