//! MIDI controller bindings (RC-005): notes and controllers of a MIDI
//! controller drive the same console actions the key profiles give keys
//! (see [`crate::console_keymap`]), on this console only.
//!
//! The host reads the controllers (on Linux, the ALSA raw MIDI ports) and
//! hands the console each note and controller message as a [`MidiInput`].
//! A binding fires on a press: a note on with a nonzero velocity, or a
//! controller crossing to 64 or more from below (a button sending 127 and
//! 0, or a fader pushed past half); the release re-arms it. Learning an
//! action binds it to the next press, taking the trigger from any other
//! action that had it.
//!
//! The bindings are console preferences, saved with the key profiles:
//!
//! ```text
//! keymap.midi.note.1.60 = cut
//! keymap.midi.cc.10.7 = fade
//! keymap.midi.nrpn.1.1234 = cut
//! ```
//!
//! where the trigger is `note`, `cc`, `nrpn`, or `rpn`, the channel `1`
//! through `16`, and the note or controller number `0` through `127` (`0`
//! through `16383` for an NRPN or RPN parameter), and the value an
//! [`crate::console_keymap::ConsoleAction::token`].

pub use fm_ui_model::device_workflow::{
    MAX_MIDI_BINDINGS, MidiBindings, MidiControlKind, MidiFeedback, MidiInput, MidiTrigger,
    MidiValueTarget,
};

#[cfg(test)]
use crate::console_keymap::ConsoleAction;
#[cfg(test)]
use crate::l10n::Locale;

#[cfg(test)]
mod tests {
    use super::*;

    fn note(channel: u8, number: u16) -> MidiTrigger {
        MidiTrigger::new(MidiControlKind::Note, channel, number).unwrap()
    }

    fn cc(channel: u8, number: u16) -> MidiTrigger {
        MidiTrigger::new(MidiControlKind::Control, channel, number).unwrap()
    }

    fn parameter(kind: MidiControlKind, channel: u8, number: u16) -> MidiTrigger {
        MidiTrigger::new(kind, channel, number).unwrap()
    }

    #[test]
    fn triggers_are_bounded_and_round_trip_their_tokens() {
        assert_eq!(MidiTrigger::new(MidiControlKind::Note, 0, 60), None);
        assert_eq!(MidiTrigger::new(MidiControlKind::Note, 17, 60), None);
        assert_eq!(MidiTrigger::new(MidiControlKind::Control, 1, 128), None);
        for trigger in [note(1, 0), note(16, 127), cc(10, 7)] {
            assert_eq!(MidiTrigger::from_token(&trigger.token()), Some(trigger));
        }
        assert_eq!(note(1, 60).token(), "note.1.60");
        assert_eq!(cc(10, 7).token(), "cc.10.7");
        for bad in ["note.1", "note.01.60", "pad.1.60", "cc.1.7.0", "note.0.1"] {
            assert_eq!(MidiTrigger::from_token(bad), None, "{bad}");
        }
        assert_eq!(note(1, 60).text(Locale::ENGLISH), "Note 60 · ch 1");
        assert_eq!(cc(10, 7).text(Locale::ENGLISH), "CC 7 · ch 10");
    }

    #[test]
    fn parameters_use_their_full_fourteen_bits() {
        let nrpn = parameter(MidiControlKind::Nrpn, 3, 0x1234);
        let rpn = parameter(MidiControlKind::Rpn, 16, 16_383);
        assert_eq!(nrpn.token(), "nrpn.3.4660");
        assert_eq!(rpn.token(), "rpn.16.16383");
        for trigger in [nrpn, rpn] {
            assert_eq!(MidiTrigger::from_token(&trigger.token()), Some(trigger));
        }
        assert_eq!(nrpn.text(Locale::ENGLISH), "NRPN 4,660 · ch 3");
        assert_eq!(rpn.text(Locale::ENGLISH), "RPN 16,383 · ch 16");
        // A note or controller stops at 127; a parameter stops at 16383.
        assert_eq!(MidiTrigger::new(MidiControlKind::Note, 1, 128), None);
        assert_eq!(MidiTrigger::new(MidiControlKind::Control, 1, 128), None);
        assert_eq!(MidiTrigger::new(MidiControlKind::Nrpn, 1, 16_384), None);
        assert_eq!(MidiTrigger::new(MidiControlKind::Rpn, 1, 16_384), None);
        assert_eq!(MidiTrigger::new(MidiControlKind::Nrpn, 0, 1), None);
        assert_eq!(MidiTrigger::new(MidiControlKind::Rpn, 17, 1), None);
        for bad in ["nrpn.1.16384", "rpn.01.1", "nrpn.1", "nrpn.1.1.1"] {
            assert_eq!(MidiTrigger::from_token(bad), None, "{bad}");
        }
    }

    #[test]
    fn presses_fire_once_until_released() {
        let mut bindings = MidiBindings::default();
        let input = |trigger, value| MidiInput { trigger, value };
        let pad = note(1, 60);
        let button = cc(1, 20);
        let presses = bindings.presses(&[
            input(pad, 100),
            input(pad, 90),
            input(button, 127),
            input(button, 80),
            input(pad, 0),
            input(pad, 1),
            input(button, 10),
            input(button, 64),
        ]);
        assert_eq!(presses, [pad, button, pad, button]);
    }

    #[test]
    fn binding_moves_a_trigger_and_round_trips_through_preferences() {
        let mut bindings = MidiBindings::default();
        assert!(bindings.bind(note(1, 60), ConsoleAction::Cut));
        assert!(bindings.bind(cc(10, 7), ConsoleAction::Fade));
        // The pad moves to Fade; Fade's controller and Cut's binding go.
        assert!(bindings.bind(note(1, 60), ConsoleAction::Fade));
        assert_eq!(bindings.action(note(1, 60)), Some(ConsoleAction::Fade));
        assert_eq!(bindings.trigger_of(ConsoleAction::Cut), None);
        assert_eq!(bindings.action(cc(10, 7)), None);
        assert!(bindings.bind(cc(10, 7), ConsoleAction::Preview(2)));
        let entries = bindings.preference_entries();
        assert_eq!(
            entries,
            [
                ("keymap.midi.note.1.60".to_owned(), "fade".to_owned()),
                ("keymap.midi.cc.10.7".to_owned(), "preview.2".to_owned()),
            ]
        );
        let mut read = MidiBindings::default();
        for (key, value) in &entries {
            assert!(read.apply_preference(key, value), "{key}");
        }
        assert_eq!(read, bindings);
        assert!(!read.apply_preference("keymap.midi.note.1.61", "warp"));
        assert!(!read.apply_preference("keymap.midi.drum.1.61", "cut"));
        assert!(read.unbind(ConsoleAction::Fade));
        assert!(!read.unbind(ConsoleAction::Fade));
        // The console keeps at most 64 bindings.
        let mut full = MidiBindings::default();
        for (number, action) in ConsoleAction::all().into_iter().enumerate() {
            let number = u16::try_from(number).unwrap();
            assert_eq!(
                full.bind(note(2, number), action),
                usize::from(number) < MAX_MIDI_BINDINGS
            );
        }
    }

    #[test]
    fn the_replay_transport_binds_eight_notes() {
        let mut bindings = MidiBindings::default();
        assert_eq!(bindings.bind_replay_transport(), 8);
        let note = |number| MidiTrigger::new(MidiControlKind::Note, 1, number).unwrap();
        assert_eq!(bindings.action(note(36)), Some(ConsoleAction::ReplayMarkIn));
        assert_eq!(
            bindings.action(note(38)),
            Some(ConsoleAction::ReplayCapture)
        );
        assert_eq!(
            bindings.action(note(43)),
            Some(ConsoleAction::ReplayShuttleForward)
        );
        // Running it again keeps the same eight bindings, not a copy.
        assert_eq!(bindings.bind_replay_transport(), 8);
        assert_eq!(bindings.bindings().count(), 8);
        // A transport note that other actions held moves to the transport.
        let mut held = MidiBindings::default();
        assert!(held.bind(note(36), ConsoleAction::Cut));
        assert_eq!(held.bind_replay_transport(), 8);
        assert_eq!(held.action(note(36)), Some(ConsoleAction::ReplayMarkIn));
        assert_eq!(held.trigger_of(ConsoleAction::Cut), None);
    }

    #[test]
    fn the_second_replay_transport_binds_channel_two_notes() {
        let mut bindings = MidiBindings::default();
        assert_eq!(bindings.bind_replay_transport_b(), 5);
        let note = |number| MidiTrigger::new(MidiControlKind::Note, 2, number).unwrap();
        assert_eq!(
            bindings.action(note(39)),
            Some(ConsoleAction::ReplayPlayPauseB)
        );
        assert_eq!(
            bindings.action(note(40)),
            Some(ConsoleAction::ReplayStepBackB)
        );
        assert_eq!(
            bindings.action(note(43)),
            Some(ConsoleAction::ReplayShuttleForwardB)
        );
        // The first transport's channel is untouched.
        assert_eq!(bindings.action(note(36)), None);
        // Running it again keeps the same five bindings, not a copy.
        assert_eq!(bindings.bind_replay_transport_b(), 5);
        assert_eq!(bindings.bindings().count(), 5);
        // Both presets coexist on their own channels.
        assert_eq!(bindings.bind_replay_transport(), 8);
        assert_eq!(bindings.bindings().count(), 13);
    }

    #[test]
    fn a_value_binding_round_trips_and_is_exclusive() {
        let mut bindings = MidiBindings::default();
        let trigger = cc(1, 7);
        assert!(bindings.bind_value(trigger, MidiValueTarget::MonitorLevel));
        assert_eq!(
            bindings.value_target(trigger),
            Some(MidiValueTarget::MonitorLevel)
        );
        assert_eq!(
            bindings.value_trigger(MidiValueTarget::MonitorLevel),
            Some(trigger)
        );
        assert_eq!(bindings.action(trigger), None);
        let entries = bindings.preference_entries();
        assert_eq!(
            entries,
            [(
                "keymap.midi.value.cc.1.7".to_owned(),
                "monitor_level".to_owned()
            )]
        );
        let mut read = MidiBindings::default();
        for (key, value) in &entries {
            assert!(read.apply_preference(key, value), "{key}");
        }
        assert_eq!(read, bindings);
        // An action and a value cannot share one control.
        assert!(bindings.bind(trigger, ConsoleAction::Cut));
        assert!(bindings.value_target(trigger).is_none());
        assert_eq!(bindings.action(trigger), Some(ConsoleAction::Cut));
        assert!(bindings.bind_value(trigger, MidiValueTarget::MonitorLevel));
        assert_eq!(bindings.action(trigger), None);
        assert!(bindings.unbind_value(MidiValueTarget::MonitorLevel));
        assert!(!bindings.unbind_value(MidiValueTarget::MonitorLevel));
    }
}
