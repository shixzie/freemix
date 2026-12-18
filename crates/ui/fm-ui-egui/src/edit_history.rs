//! Undo, redo, and the project edit padlock.
//!
//! Pure view-model helpers in [`fm_ui_model::edit_history`] decide
//! availability, lock wording and refusal presentation; this module adapts
//! them to the egui shell's state and [`StudioIntent`] shapes. History lives
//! on the server and is shared by every editor, so Undo and Redo always name
//! the edit the operator saw and the server refuses a different one instead
//! of reverting someone else's later work.

use core::ops::Deref;

use egui::{Event, Key, Ui};
use fm_types::InputId;
use fm_ui_model::edit_history as model;

use crate::{StudioIntent, StudioUiState};

pub use model::{
    CommandRefusalNotice, EditLockSummary, HistoryActionAvailability, HistoryVerb, REDO_SHORTCUT,
    UNDO_SHORTCUT, command_rejection_message,
};
pub(crate) use model::{INPUT_LOCKED_REASON, PROJECT_LOCKED_REASON};

/// The top-bar padlock: current project lock state and whether it toggles.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PadlockToggle(pub(crate) model::PadlockToggle);

impl Deref for PadlockToggle {
    type Target = model::PadlockToggle;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl PadlockToggle {
    /// The intent a click emits, when toggling is available.
    #[must_use]
    pub const fn intent(self) -> Option<StudioIntent> {
        if self.0.enabled {
            Some(StudioIntent::SetProjectLock {
                locked: !self.0.locked,
            })
        } else {
            None
        }
    }
}

/// Computes the padlock state and whether this session may toggle it. The
/// padlock is an `edit_project` action and is never blocked by itself.
#[must_use]
pub fn padlock_toggle(state: &StudioUiState) -> PadlockToggle {
    PadlockToggle(model::padlock_toggle(
        state.control_gate(),
        state.view.as_ref(),
    ))
}

/// Undo and Redo availability for one frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EditHistoryAvailability(pub(crate) model::EditHistoryAvailability);

impl Deref for EditHistoryAvailability {
    type Target = model::EditHistoryAvailability;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl EditHistoryAvailability {
    /// The Undo intent, when Undo is available.
    #[must_use]
    pub const fn undo_intent(self) -> Option<StudioIntent> {
        match self.0.undo_expected_edit() {
            Some(expected_edit) => Some(StudioIntent::Undo { expected_edit }),
            None => None,
        }
    }

    /// The Redo intent, when Redo is available.
    #[must_use]
    pub const fn redo_intent(self) -> Option<StudioIntent> {
        match self.0.redo_expected_edit() {
            Some(expected_edit) => Some(StudioIntent::Redo { expected_edit }),
            None => None,
        }
    }
}

/// Computes Undo and Redo availability in the order an operator would fix
/// it: connection, synchronized state, `edit_project` permission, the
/// project padlock, then an empty history.
#[must_use]
pub fn edit_history_availability(state: &StudioUiState) -> EditHistoryAvailability {
    EditHistoryAvailability(model::edit_history_availability(
        state.control_gate(),
        state.view.as_ref(),
    ))
}

/// Summarizes the replicated padlocks; empty without synchronized state.
#[must_use]
pub fn edit_lock_summary(state: &StudioUiState) -> EditLockSummary {
    model::edit_lock_summary(state.view.as_ref())
}

/// Returns why Stinger slot setup is blocked by the project padlock, if it is.
/// Slot configuration is a project edit; firing a Stinger is live switching
/// and is never locked.
#[must_use]
pub fn stinger_edit_lock_reason(state: &StudioUiState) -> Option<&'static str> {
    model::stinger_edit_lock_reason(state.view.as_ref())
}

/// Returns why one input's rename or move is blocked by a padlock, if it is.
#[must_use]
pub fn input_edit_lock_reason(state: &StudioUiState, input: InputId) -> Option<&'static str> {
    model::input_edit_lock_reason(state.view.as_ref(), input)
}

/// Handles Ctrl+Z (Undo) and Ctrl+Shift+Z (Redo), using the platform command
/// key. Keys are consumed only when their action is available, and never
/// while a text field owns the keyboard (its own undo wins there).
pub(crate) fn history_shortcuts(
    ui: &mut Ui,
    availability: EditHistoryAvailability,
) -> Vec<StudioIntent> {
    if ui.ctx().egui_wants_keyboard_input() {
        return Vec::new();
    }
    ui.input_mut(|input| {
        let mut intents = Vec::new();
        input.events.retain(|event| {
            let Event::Key {
                key: Key::Z,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            if !modifiers.command || modifiers.alt {
                return true;
            }
            let intent = if modifiers.shift {
                availability.redo_intent()
            } else {
                availability.undo_intent()
            };
            intent.is_none_or(|intent| {
                intents.push(intent);
                false
            })
        });
        intents
    })
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use egui::Modifiers;

    use super::*;
    use crate::StudioConnectionStatus;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn availability(undo: Option<u64>, redo: Option<u64>) -> EditHistoryAvailability {
        EditHistoryAvailability(model::EditHistoryAvailability {
            undo: HistoryActionAvailability {
                expected_edit: undo,
                reason: if undo.is_some() {
                    ""
                } else {
                    model::NOTHING_TO_UNDO_REASON
                },
                locked: false,
                depth: 1,
            },
            redo: HistoryActionAvailability {
                expected_edit: redo,
                reason: if redo.is_some() {
                    ""
                } else {
                    model::NOTHING_TO_REDO_REASON
                },
                locked: false,
                depth: 1,
            },
        })
    }

    #[test]
    fn edit_history_adapters_pass_the_session_gate_and_view() {
        let state = StudioUiState::new(StudioConnectionStatus::Disconnected);
        assert_eq!(
            edit_history_availability(&state).undo.reason,
            "there is no control connection"
        );
        let padlock = padlock_toggle(&state);
        assert!(!padlock.enabled && !padlock.locked);
        assert_eq!(padlock.reason, "there is no control connection");
        assert_eq!(padlock.intent(), None);
        assert_eq!(edit_lock_summary(&state), EditLockSummary::default());
        assert_eq!(stinger_edit_lock_reason(&state), None);
        assert_eq!(input_edit_lock_reason(&state, input(1)), None);
    }

    #[test]
    fn history_intents_target_the_edit_the_operator_saw() {
        let available = availability(Some(7), Some(8));
        assert_eq!(
            available.undo_intent(),
            Some(StudioIntent::Undo { expected_edit: 7 })
        );
        assert_eq!(
            available.redo_intent(),
            Some(StudioIntent::Redo { expected_edit: 8 })
        );
        let empty = availability(None, None);
        assert_eq!(empty.undo_intent(), None);
        assert_eq!(empty.redo_intent(), None);
    }

    #[test]
    fn padlock_intents_flip_only_when_toggling_is_enabled() {
        let unlocked = PadlockToggle(model::PadlockToggle {
            locked: false,
            enabled: true,
            reason: "",
        });
        assert_eq!(
            unlocked.intent(),
            Some(StudioIntent::SetProjectLock { locked: true })
        );
        assert_eq!(unlocked.label(), "UNLOCKED");
        let locked = PadlockToggle(model::PadlockToggle {
            locked: true,
            enabled: true,
            reason: "",
        });
        assert_eq!(
            locked.intent(),
            Some(StudioIntent::SetProjectLock { locked: false })
        );
        let read_only = PadlockToggle(model::PadlockToggle {
            locked: true,
            enabled: false,
            reason: "denied",
        });
        assert_eq!(read_only.intent(), None);
    }

    #[test]
    fn ctrl_z_and_ctrl_shift_z_emit_history_intents_only_when_available() {
        let context = egui::Context::default();
        let key = |modifiers| Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        // egui reports a press of a key that is still down as a repeat.
        let release = || Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let run = |events, availability, focused| {
            context.begin_pass(egui::RawInput {
                events,
                ..Default::default()
            });
            if focused {
                context.memory_mut(|memory| memory.request_focus(egui::Id::new("text-editor")));
            }
            let mut ui = egui::Ui::new(
                context.clone(),
                egui::Id::new("history-shortcuts"),
                egui::UiBuilder::new()
                    .layer_id(egui::LayerId::background())
                    .max_rect(context.viewport_rect()),
            );
            let intents = history_shortcuts(&mut ui, availability);
            let remaining = context.input(|input| input.events.len());
            drop(ui);
            let _ = context.end_pass();
            (intents, remaining)
        };
        let command_shift = Modifiers {
            shift: true,
            ..Modifiers::COMMAND
        };
        let available = availability(Some(7), Some(8));
        let (intents, remaining) = run(
            vec![
                key(Modifiers::COMMAND),
                release(),
                key(command_shift),
                release(),
                key(Modifiers::NONE),
                release(),
                key(Modifiers::ALT | Modifiers::COMMAND),
                release(),
            ],
            available,
            false,
        );
        assert_eq!(
            intents,
            [
                StudioIntent::Undo { expected_edit: 7 },
                StudioIntent::Redo { expected_edit: 8 },
            ]
        );
        // Plain Z, Ctrl+Alt+Z, and every release stay unhandled.
        assert_eq!(remaining, 6);

        let empty = availability(None, None);
        let (intents, remaining) = run(
            vec![
                key(Modifiers::COMMAND),
                release(),
                key(command_shift),
                release(),
            ],
            empty,
            false,
        );
        assert_eq!(intents, []);
        assert_eq!(remaining, 4);

        let (intents, _) = run(vec![key(Modifiers::COMMAND), release()], available, true);
        assert!(intents.is_empty(), "a focused text field keeps Ctrl+Z");
    }
}
