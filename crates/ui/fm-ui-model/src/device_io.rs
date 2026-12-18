//! Toolkit-free OS input-device byte parsing and encoding (RC-005).
//!
//! The native host reads MIDI and Linux HID event streams from the operating
//! system. The byte-level state machines live here so their protocol behavior
//! is testable without a controller or OS device: MIDI 1.0 note/controller
//! parsing (running status, real-time bytes, NRPN/RPN selection), MIDI
//! feedback bytes, and Linux `input_event` records for X-keys-style panels.

use crate::device_workflow::{
    HidInput, HidTrigger, MidiControlKind, MidiFeedback, MidiInput, MidiTrigger,
};

/// One channel's selected NRPN and RPN parameter numbers.
#[derive(Clone, Copy, Debug, Default)]
struct Parameters {
    /// The 14-bit parameter number the NRPN select controllers last set.
    nrpn: u16,
    /// The 14-bit parameter number the RPN select controllers last set.
    rpn: u16,
    /// The kind the last parameter select message named.
    selected: Option<MidiControlKind>,
}

/// A MIDI 1.0 byte stream's note on, note off, and control change
/// messages: running status is kept, real-time bytes (`F8`–`FF`) pass
/// through anywhere, and every other message (`SysEx`, system common,
/// program change, pressure, pitch bend) is skipped.
///
/// An NRPN or RPN is two parameter select controllers (99/98 and 101/100)
/// followed by a data entry (6); the parser keeps each channel's selected
/// parameter and reports the data entry as a [`MidiControlKind::Nrpn`] or
/// [`MidiControlKind::Rpn`] input numbered by that 14-bit parameter. The
/// data entry's least significant byte (38) is not reported: a press is
/// the high byte crossing 64, as with any other controller.
#[derive(Debug, Default)]
pub struct NoteParser {
    /// The running channel-voice status, while one is in force.
    status: Option<u8>,
    data: [u8; 2],
    len: usize,
    /// Each channel's selected NRPN and RPN.
    parameters: [Parameters; 16],
}

impl NoteParser {
    /// Feeds the next bytes read from a port, returning every completed note,
    /// controller, or selected parameter message in order.
    #[must_use]
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<MidiInput> {
        let mut inputs = Vec::new();
        for &byte in bytes {
            if byte >= 0xF8 {
                continue;
            }
            if byte >= 0x80 {
                // A channel-voice status starts a message; anything else
                // (SysEx and system common) cancels running status.
                self.status = (byte < 0xF0).then_some(byte);
                self.len = 0;
                continue;
            }
            let Some(status) = self.status else {
                continue;
            };
            self.data[self.len] = byte;
            self.len += 1;
            let needed = match status & 0xF0 {
                0xC0 | 0xD0 => 1,
                _ => 2,
            };
            if self.len < needed {
                continue;
            }
            self.len = 0;
            let channel = (status & 0x0F) + 1;
            let [number, value] = self.data;
            let (kind, number, value) = match status & 0xF0 {
                0x80 => (MidiControlKind::Note, u16::from(number), 0),
                0x90 => (MidiControlKind::Note, u16::from(number), value),
                0xB0 => {
                    let parameter = &mut self.parameters[usize::from(channel - 1)];
                    match number {
                        // A parameter select: 99/98 pick an NRPN, 101/100 an
                        // RPN, the higher byte first.
                        99 | 98 => {
                            let shift = if number == 99 { 7 } else { 0 };
                            let mask = if number == 99 { 0x007F } else { 0x3F80 };
                            parameter.nrpn = (parameter.nrpn & mask) | (u16::from(value) << shift);
                            parameter.selected = Some(MidiControlKind::Nrpn);
                            continue;
                        }
                        101 | 100 => {
                            let shift = if number == 101 { 7 } else { 0 };
                            let mask = if number == 101 { 0x007F } else { 0x3F80 };
                            parameter.rpn = (parameter.rpn & mask) | (u16::from(value) << shift);
                            parameter.selected = Some(MidiControlKind::Rpn);
                            continue;
                        }
                        // Data entry: the selected parameter's new value. RPN
                        // 16383 is the null parameter (nothing is selected).
                        6 => match parameter.selected {
                            Some(MidiControlKind::Nrpn) => {
                                (MidiControlKind::Nrpn, parameter.nrpn, value)
                            }
                            Some(MidiControlKind::Rpn) if parameter.rpn != 16_383 => {
                                (MidiControlKind::Rpn, parameter.rpn, value)
                            }
                            _ => continue,
                        },
                        _ => (MidiControlKind::Control, u16::from(number), value),
                    }
                }
                _ => continue,
            };
            if let Some(trigger) = MidiTrigger::new(kind, channel, number) {
                inputs.push(MidiInput { trigger, value });
            }
        }
        inputs
    }
}

/// The controller bytes that set a bound control's lamp: a note on or
/// control change, or (for an NRPN or RPN) the parameter select controllers
/// followed by the data entry.
#[must_use]
pub fn feedback_bytes(feedback: MidiFeedback) -> Vec<u8> {
    let channel = (feedback.trigger.channel - 1) & 0x0F;
    let number = feedback.trigger.number.to_le_bytes()[0];
    match feedback.trigger.kind {
        MidiControlKind::Note => vec![0x90 | channel, number, feedback.value],
        MidiControlKind::Control => vec![0xB0 | channel, number, feedback.value],
        MidiControlKind::Nrpn | MidiControlKind::Rpn => {
            let (select, entry) = match feedback.trigger.kind {
                MidiControlKind::Nrpn => (99, 98),
                _ => (101, 100),
            };
            let high = (feedback.trigger.number >> 7).to_le_bytes()[0];
            let low = (feedback.trigger.number & 0x7F).to_le_bytes()[0];
            vec![
                0xB0 | channel,
                select,
                high,
                0xB0 | channel,
                entry,
                low,
                0xB0 | channel,
                6,
                feedback.value,
            ]
        }
    }
}

/// Linux's `EV_KEY` event type.
pub const HID_EV_KEY: u16 = 1;

/// Linux `input_event` size: a 16-byte `timeval` then type, code, and value
/// on a 64-bit target, an 8-byte one on a 32-bit target.
#[cfg(target_pointer_width = "64")]
pub const HID_EVENT_BYTES: usize = 24;
#[cfg(not(target_pointer_width = "64"))]
pub const HID_EVENT_BYTES: usize = 16;

/// Parses one whole Linux `input_event` record into `(type, code, value)`.
#[must_use]
pub fn parse_hid_event(record: &[u8]) -> Option<(u16, u16, i32)> {
    if record.len() < HID_EVENT_BYTES {
        return None;
    }
    let offset = HID_EVENT_BYTES - 8;
    let kind = u16::from_ne_bytes([record[offset], record[offset + 1]]);
    let code = u16::from_ne_bytes([record[offset + 2], record[offset + 3]]);
    let value = i32::from_ne_bytes([
        record[offset + 4],
        record[offset + 5],
        record[offset + 6],
        record[offset + 7],
    ]);
    Some((kind, code, value))
}

/// Parses whole Linux `input_event` records into `(type, code, value)`.
#[must_use]
pub fn parse_hid_events(bytes: &[u8]) -> Vec<(u16, u16, i32)> {
    bytes
        .chunks_exact(HID_EVENT_BYTES)
        .filter_map(parse_hid_event)
        .collect()
}

/// Decodes one Linux `input_event` record as a button-panel press or release.
/// Returns `None` for non-key events, autorepeats, or an unusable device
/// name/code.
#[must_use]
pub fn decode_hid_key(device: &str, record: &[u8]) -> Option<HidInput> {
    let (kind, code, value) = parse_hid_event(record)?;
    if kind != HID_EV_KEY || (value != 0 && value != 1) {
        return None;
    }
    Some(HidInput {
        trigger: HidTrigger::new(device, code)?,
        pressed: value == 1,
    })
}

/// Whether a device name names an X-keys button panel.
#[must_use]
pub fn is_xkeys_panel(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("x-keys") || lower.contains("xkeys") || lower.contains("xk-")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(kind: MidiControlKind, channel: u8, number: u16, value: u8) -> MidiInput {
        MidiInput {
            trigger: MidiTrigger::new(kind, channel, number).unwrap(),
            value,
        }
    }

    #[test]
    fn only_notes_and_controllers_reach_the_console() {
        let mut parser = NoteParser::default();
        // Program change, note off on channel 16, a clock byte inside a
        // running-status note on, SysEx, then a data byte with no status.
        let inputs = parser.feed(&[
            0xC0, 5, 0x8F, 10, 64, 0x90, 60, 0xF8, 100, 61, 0, 0xF0, 1, 2, 0xF7, 7,
        ]);
        assert_eq!(
            inputs,
            [
                input(MidiControlKind::Note, 16, 10, 0),
                input(MidiControlKind::Note, 1, 60, 100),
                input(MidiControlKind::Note, 1, 61, 0),
            ]
        );
        // A message split across reads completes on the next one.
        assert_eq!(parser.feed(&[0xB2, 7]), Vec::new());
        assert_eq!(
            parser.feed(&[127]),
            [input(MidiControlKind::Control, 3, 7, 127)]
        );
    }

    #[test]
    fn parameter_selects_number_the_data_entry() {
        let mut parser = NoteParser::default();
        // NRPN 0x1234 on channel 1, then data entry 100.
        assert_eq!(
            parser.feed(&[0xB0, 99, 0x24, 0xB0, 98, 0x34, 0xB0, 6, 100]),
            [input(MidiControlKind::Nrpn, 1, 0x1234, 100)]
        );
        // The selected parameter stays until another select; a data entry
        // below 64 releases it.
        assert_eq!(
            parser.feed(&[0xB0, 6, 10]),
            [input(MidiControlKind::Nrpn, 1, 0x1234, 10)]
        );
        // RPN 0 on another channel; selects are per channel.
        assert_eq!(
            parser.feed(&[0xB1, 101, 0, 0xB1, 100, 0, 0xB1, 6, 127]),
            [input(MidiControlKind::Rpn, 2, 0, 127)]
        );
        assert_eq!(
            parser.feed(&[0xB0, 6, 64]),
            [input(MidiControlKind::Nrpn, 1, 0x1234, 64)]
        );
        // RPN 16383 is the null parameter: its data entry is ignored.
        assert_eq!(
            parser.feed(&[0xB1, 101, 127, 0xB1, 100, 127, 0xB1, 6, 100]),
            Vec::new()
        );
        // A data entry with no parameter selected yet is not a parameter.
        let mut fresh = NoteParser::default();
        assert_eq!(fresh.feed(&[0xB0, 6, 100]), Vec::new());
        assert_eq!(
            fresh.feed(&[0xB0, 7, 100]),
            [input(MidiControlKind::Control, 1, 7, 100)]
        );
    }

    #[test]
    fn feedback_bytes_are_note_on_and_control_change() {
        let note = MidiFeedback {
            trigger: MidiTrigger::new(MidiControlKind::Note, 2, 60).unwrap(),
            value: 127,
        };
        assert_eq!(feedback_bytes(note), [0x91, 60, 127]);
        let control = MidiFeedback {
            trigger: MidiTrigger::new(MidiControlKind::Control, 16, 7).unwrap(),
            value: 0,
        };
        assert_eq!(feedback_bytes(control), [0xBF, 7, 0]);
    }

    #[test]
    fn feedback_bytes_select_a_parameter_before_its_value() {
        let nrpn = MidiFeedback {
            trigger: MidiTrigger::new(MidiControlKind::Nrpn, 3, 0x1234).unwrap(),
            value: 64,
        };
        assert_eq!(
            feedback_bytes(nrpn),
            [0xB2, 99, 0x24, 0xB2, 98, 0x34, 0xB2, 6, 64]
        );
        let rpn = MidiFeedback {
            trigger: MidiTrigger::new(MidiControlKind::Rpn, 1, 0).unwrap(),
            value: 127,
        };
        assert_eq!(
            feedback_bytes(rpn),
            [0xB0, 101, 0, 0xB0, 100, 0, 0xB0, 6, 127]
        );
    }

    fn event_record(kind: u16, code: u16, value: i32) -> Vec<u8> {
        let mut record = vec![0_u8; HID_EVENT_BYTES];
        let offset = HID_EVENT_BYTES - 8;
        record[offset..offset + 2].copy_from_slice(&kind.to_ne_bytes());
        record[offset + 2..offset + 4].copy_from_slice(&code.to_ne_bytes());
        record[offset + 4..offset + 8].copy_from_slice(&value.to_ne_bytes());
        record
    }

    #[test]
    fn input_events_parse_type_code_and_value() {
        let record = event_record(HID_EV_KEY, 59, 1);
        assert_eq!(parse_hid_events(&record), [(HID_EV_KEY, 59, 1)]);
        assert_eq!(parse_hid_event(&record), Some((HID_EV_KEY, 59, 1)));
        // A partial record is ignored.
        assert!(parse_hid_events(&record[..HID_EVENT_BYTES - 1]).is_empty());
        assert_eq!(parse_hid_event(&record[..HID_EVENT_BYTES - 1]), None);
    }

    #[test]
    fn hid_keys_decode_press_and_release_only() {
        let trigger = HidTrigger::new("X-keys", 59).unwrap();
        let press = event_record(HID_EV_KEY, 59, 1);
        assert_eq!(
            decode_hid_key("X-keys", &press),
            Some(HidInput {
                trigger: trigger.clone(),
                pressed: true
            })
        );
        let release = event_record(HID_EV_KEY, 59, 0);
        assert_eq!(
            decode_hid_key("X-keys", &release),
            Some(HidInput {
                trigger,
                pressed: false
            })
        );
        // Autorepeat and non-key events are ignored.
        assert_eq!(
            decode_hid_key("X-keys", &event_record(HID_EV_KEY, 59, 2)),
            None
        );
        assert_eq!(decode_hid_key("X-keys", &event_record(0, 59, 1)), None);
    }

    #[test]
    fn only_x_keys_like_names_are_panels() {
        assert!(is_xkeys_panel("X-keys Stick"));
        assert!(is_xkeys_panel("XK-24"));
        assert!(is_xkeys_panel("xkeys-128"));
        assert!(!is_xkeys_panel("AT Translated Set 2 keyboard"));
        assert!(!is_xkeys_panel("USB Optical Mouse"));
    }
}
