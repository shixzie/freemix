//! Console selected-input binding for fires (RC-004), toolkit-free.
//!
//! A shortcut fire or cue GO/Arm may target "the selected input": the input
//! selected on the console that fires it. The selection is local to the
//! console, never sent on its own; it rides along in the command's
//! `selected` target binding and the authority resolves action targets there.

use fm_protocol::{CueOperation, WireInputId, WireTargetBindings};
use fm_types::InputId;

use crate::cue_workflow::CueIntent;
use crate::shortcut_workflow::ShortcutIntent;

/// Gives `targets` `selected` when they do not already name one. Returns
/// whether a new selection was bound.
pub fn bind_target_selection(selected: Option<InputId>, targets: &mut WireTargetBindings) -> bool {
    let Some(selected) = selected.map(WireInputId::from_domain) else {
        return false;
    };
    if targets.selected.is_some() {
        return false;
    }
    targets.selected = Some(selected);
    true
}

/// Replaces `targets.selected` with `selected`.
pub fn set_target_selection(selected: InputId, targets: &mut WireTargetBindings) {
    targets.selected = Some(WireInputId::from_domain(selected));
}

fn shortcut_targets(intent: &mut ShortcutIntent) -> Option<&mut WireTargetBindings> {
    match intent {
        ShortcutIntent::Fire { targets, .. } => Some(targets),
        ShortcutIntent::Set { .. } | ShortcutIntent::Remove { .. } => None,
    }
}

fn cue_targets(intent: &mut CueIntent) -> Option<&mut WireTargetBindings> {
    match intent {
        CueIntent::Control {
            operation: CueOperation::Go { targets, .. } | CueOperation::Arm { targets, .. },
            ..
        } => Some(targets),
        CueIntent::Set { .. }
        | CueIntent::Remove { .. }
        | CueIntent::Control {
            operation:
                CueOperation::Standby { .. }
                | CueOperation::Back
                | CueOperation::Skip
                | CueOperation::Stop
                | CueOperation::Reset
                | CueOperation::Disarm,
            ..
        } => None,
    }
}

/// Gives a shortcut fire `selected` when its targets name none.
pub fn bind_shortcut_selection(selected: Option<InputId>, intent: &mut ShortcutIntent) -> bool {
    let Some(targets) = shortcut_targets(intent) else {
        return false;
    };
    bind_target_selection(selected, targets)
}

/// Replaces a shortcut fire's selected input.
pub fn set_shortcut_selection(selected: InputId, intent: &mut ShortcutIntent) -> bool {
    let Some(targets) = shortcut_targets(intent) else {
        return false;
    };
    set_target_selection(selected, targets);
    true
}

/// Gives a cue GO or Arm `selected` when its targets name none.
pub fn bind_cue_selection(selected: Option<InputId>, intent: &mut CueIntent) -> bool {
    let Some(targets) = cue_targets(intent) else {
        return false;
    };
    bind_target_selection(selected, targets)
}

/// Replaces a cue GO or Arm's selected input.
pub fn set_cue_selection(selected: InputId, intent: &mut CueIntent) -> bool {
    let Some(targets) = cue_targets(intent) else {
        return false;
    };
    set_target_selection(selected, targets);
    true
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{FireValue, WireInputId};

    use super::*;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn wire(value: u128) -> WireInputId {
        WireInputId::from_domain(input(value))
    }

    fn fire(selected: Option<InputId>) -> ShortcutIntent {
        ShortcutIntent::Fire {
            shortcut: 1,
            targets: WireTargetBindings {
                selected: selected.map(WireInputId::from_domain),
                ..WireTargetBindings::default()
            },
            value: None,
        }
    }

    fn go(selected: Option<InputId>) -> CueIntent {
        CueIntent::Control {
            list: 1,
            operation: CueOperation::Go {
                cue: None,
                targets: WireTargetBindings {
                    selected: selected.map(WireInputId::from_domain),
                    ..WireTargetBindings::default()
                },
            },
        }
    }

    fn arm(selected: Option<InputId>) -> CueIntent {
        CueIntent::Control {
            list: 1,
            operation: CueOperation::Arm {
                cue: Some(2),
                in_ms: 1_000,
                targets: WireTargetBindings {
                    selected: selected.map(WireInputId::from_domain),
                    ..WireTargetBindings::default()
                },
            },
        }
    }

    fn selected_of(intent: &ShortcutIntent) -> Option<WireInputId> {
        match intent {
            ShortcutIntent::Fire { targets, .. } => targets.selected,
            _ => panic!("not a fire"),
        }
    }

    fn cue_selected(intent: &CueIntent) -> Option<WireInputId> {
        match intent {
            CueIntent::Control {
                operation: CueOperation::Go { targets, .. } | CueOperation::Arm { targets, .. },
                ..
            } => targets.selected,
            _ => panic!("not a GO or Arm"),
        }
    }

    #[test]
    fn binding_fills_only_missing_selection_for_shortcut_and_cue_targets() {
        let mut fire_intent = fire(None);
        let mut go_intent = go(None);
        let mut arm_intent = arm(None);
        assert!(bind_shortcut_selection(Some(input(7)), &mut fire_intent));
        assert!(bind_cue_selection(Some(input(7)), &mut go_intent));
        assert!(bind_cue_selection(Some(input(7)), &mut arm_intent));
        assert_eq!(selected_of(&fire_intent), Some(wire(7)));
        assert_eq!(cue_selected(&go_intent), Some(wire(7)));
        assert_eq!(cue_selected(&arm_intent), Some(wire(7)));

        // An explicit selection already carried by a fire is never replaced.
        let mut bound = fire(Some(input(3)));
        assert!(!bind_shortcut_selection(Some(input(7)), &mut bound));
        assert_eq!(selected_of(&bound), Some(wire(3)));
        let mut bound_cue = go(Some(input(3)));
        assert!(!bind_cue_selection(Some(input(7)), &mut bound_cue));
        assert_eq!(cue_selected(&bound_cue), Some(wire(3)));

        // No console selection binds nothing.
        let mut unbound = fire(None);
        assert!(!bind_shortcut_selection(None, &mut unbound));
        assert_eq!(selected_of(&unbound), None);
    }

    #[test]
    fn binding_ignores_intents_without_fire_targets() {
        let mut stop = CueIntent::Control {
            list: 1,
            operation: CueOperation::Stop,
        };
        let before = stop.clone();
        assert!(!bind_cue_selection(Some(input(7)), &mut stop));
        assert_eq!(stop, before);
        assert!(!set_cue_selection(input(7), &mut stop));
        assert_eq!(stop, before);

        let mut remove = ShortcutIntent::Remove { shortcut: 2 };
        let before = remove.clone();
        assert!(!bind_shortcut_selection(Some(input(7)), &mut remove));
        assert!(!set_shortcut_selection(input(7), &mut remove));
        assert_eq!(remove, before);
    }

    #[test]
    fn replacing_selection_overrides_existing_targets_without_touching_other_bindings() {
        let value = FireValue::new(9).unwrap();
        let mut fire = ShortcutIntent::Fire {
            shortcut: 1,
            targets: WireTargetBindings {
                selected: Some(wire(3)),
                preview: Some(wire(4)),
                ..WireTargetBindings::default()
            },
            value: Some(value),
        };
        assert!(set_shortcut_selection(input(9), &mut fire));
        let ShortcutIntent::Fire {
            targets,
            value: fired_value,
            ..
        } = fire
        else {
            panic!("not a fire");
        };
        assert_eq!(targets.selected, Some(wire(9)));
        assert_eq!(targets.preview, Some(wire(4)));
        assert_eq!(targets.program, None);
        assert_eq!(fired_value, Some(value));

        let mut arm = arm(Some(input(3)));
        assert!(set_cue_selection(input(9), &mut arm));
        assert_eq!(cue_selected(&arm), Some(wire(9)));
    }
}
