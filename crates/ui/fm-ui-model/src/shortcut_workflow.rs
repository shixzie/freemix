//! Toolkit-free user-shortcut intents (RC-004).
//!
//! A studio shell edits and fires project shortcuts through these intents;
//! [`ShortcutIntent::command_payload`] maps each to its exact protocol
//! command. Selection binding of a fire's targets lives in
//! [`crate::selection`].

use fm_protocol::{CommandPayload, ShortcutSpec, WireTargetBindings};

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
}
