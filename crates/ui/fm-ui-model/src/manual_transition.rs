//! Pure manual T-bar workflow state.
//!
//! The lever, the console keys, OSC and external controllers reduce to the
//! same toolkit-free [`ManualTransitionIntent`], availability gates, typed
//! refusals and coalescing policy. A drag sends the latest position of one
//! active transition, never a backlog.

use fm_protocol::{CommandPayload, ManualTransitionKind, ManualTransitionPosition};

use crate::ManualTransitionStatus;
use crate::switching::{
    ControlGate, ControlPermission, Refusal, SessionPermissions, StudioConnectionStatus,
};

/// Session and replicated-state gates for manual T-bar controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent session and state gates
pub struct ManualTransitionGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub can_transition: bool,
    pub manual_transition_in_flight: bool,
    /// A timed transition (or a scheduled take) the daemon accepted is
    /// still being realized: Cut, transitions, Preview selection, and a
    /// T-bar start are refused until it ends (Protocol 2.86).
    pub transition_in_flight: bool,
}

impl ManualTransitionGate {
    /// Builds the gate from the shared switching control gate.
    #[must_use]
    pub const fn from_control(gate: ControlGate) -> Self {
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            can_transition: gate.permissions.transition,
            manual_transition_in_flight: gate.manual_transition_in_flight,
            transition_in_flight: gate.transition_in_flight,
        }
    }

    /// The shared switching gate this adapter represents.
    #[must_use]
    pub const fn control_gate(self) -> ControlGate {
        ControlGate {
            connection: self.connection_status,
            has_view: self.has_view,
            permissions: SessionPermissions {
                select_preview: false,
                transition: self.can_transition,
                control_audio: false,
                edit_project: false,
            },
            manual_transition_in_flight: self.manual_transition_in_flight,
            transition_in_flight: self.transition_in_flight,
        }
    }

    /// The first connection, view or permission gate that blocks the T-bar.
    #[must_use]
    pub const fn base_refusal(self) -> Option<Refusal> {
        match self.connection_status {
            StudioConnectionStatus::Ready => {}
            StudioConnectionStatus::ProtocolMismatch => {
                return Some(Refusal::ProtocolMismatch);
            }
            StudioConnectionStatus::Failed => return Some(Refusal::ConnectionFailed),
            StudioConnectionStatus::Disconnected => return Some(Refusal::NoConnection),
            StudioConnectionStatus::Launching
            | StudioConnectionStatus::Connecting
            | StudioConnectionStatus::Synchronizing
            | StudioConnectionStatus::Backoff => return Some(Refusal::NotReady),
        }
        if !self.has_view {
            return Some(Refusal::NotSynchronized);
        }
        if !self.can_transition {
            return Some(Refusal::PermissionDenied(ControlPermission::Transition));
        }
        None
    }

    /// The first gate that refuses starting a manual transition.
    #[must_use]
    pub const fn start_refusal(self) -> Option<Refusal> {
        if let Some(refusal) = self.base_refusal() {
            return Some(refusal);
        }
        if self.manual_transition_in_flight {
            return Some(Refusal::ManualTransitionInFlight);
        }
        if self.transition_in_flight {
            return Some(Refusal::TransitionInFlight);
        }
        None
    }

    /// The first gate that refuses driving or terminating an active manual
    /// transition; `active` is whether the replicated desired state is active.
    #[must_use]
    pub const fn active_refusal(self, active: bool) -> Option<Refusal> {
        if let Some(refusal) = self.base_refusal() {
            return Some(refusal);
        }
        if !active {
            return Some(Refusal::NoManualActive);
        }
        None
    }

    /// Availability of the manual start keys, the lever and the terminal
    /// controls for `active` desired state.
    #[must_use]
    pub const fn availability(self, active: bool) -> ManualTransitionAvailability {
        let base =
            self.connection_status.controls_enabled() && self.has_view && self.can_transition;
        ManualTransitionAvailability {
            start: base && !self.manual_transition_in_flight && !self.transition_in_flight,
            alpha_fade_start_exposed: true,
            active_controls: base && active,
        }
    }

    /// Resolves one manual-transition intent against the gate and desired
    /// state, returning the exact intent to send or the first refusal.
    ///
    /// # Errors
    ///
    /// Returns the session, permission, in-flight or no-active-transition
    /// refusal that blocks the intent.
    pub fn resolve(
        self,
        desired: ManualTransitionStatus,
        intent: ManualTransitionIntent,
    ) -> Result<ManualTransitionIntent, Refusal> {
        let refusal = match intent {
            ManualTransitionIntent::Start { .. } => self.start_refusal(),
            ManualTransitionIntent::SetPosition { .. }
            | ManualTransitionIntent::Commit
            | ManualTransitionIntent::Cancel => {
                self.active_refusal(matches!(desired, ManualTransitionStatus::Active(_)))
            }
        };
        match refusal {
            Some(refusal) => Err(refusal),
            None => Ok(intent),
        }
    }
}

/// Pure manual T-bar control availability derived from replicated state and session gates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ManualTransitionAvailability {
    pub start: bool,
    pub alpha_fade_start_exposed: bool,
    pub active_controls: bool,
}

/// Computes manual T-bar availability without drawing or dispatching intents.
#[must_use]
pub const fn manual_transition_availability(
    gate: ManualTransitionGate,
    active: bool,
) -> ManualTransitionAvailability {
    gate.availability(active)
}

/// The desired lever position from a replicated manual-transition status.
#[must_use]
pub const fn desired_manual_position(status: ManualTransitionStatus) -> ManualTransitionPosition {
    match status {
        ManualTransitionStatus::Inactive => ManualTransitionPosition::START,
        ManualTransitionStatus::Active(state) => state.position,
    }
}

/// A toolkit-free manual T-bar operator intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManualTransitionIntent {
    /// Starts a held manual transition of this kind.
    Start { kind: ManualTransitionKind },
    /// Sets the exact manual-transition position in basis points.
    SetPosition { position: ManualTransitionPosition },
    /// Commits the active manual transition at its current direction.
    Commit,
    /// Cancels the active manual transition and restores its starting routing.
    Cancel,
}

/// Coalesces an adjacent manual-transition intent when it is a replaceable
/// value. Only the lever position is replaceable; the latest position
/// replaces a queued one without crossing a start/commit/cancel boundary.
#[must_use]
pub const fn coalesce_adjacent(
    tail: &mut ManualTransitionIntent,
    incoming: &ManualTransitionIntent,
) -> bool {
    match (tail, incoming) {
        (
            ManualTransitionIntent::SetPosition { position: current },
            ManualTransitionIntent::SetPosition { position },
        ) => {
            *current = *position;
            true
        }
        _ => false,
    }
}

impl ManualTransitionIntent {
    /// The protocol payload for this accepted intent.
    #[must_use]
    pub fn command_payload(self) -> CommandPayload {
        match self {
            Self::Start { kind } => CommandPayload::StartManualTransition { kind },
            Self::SetPosition { position } => {
                CommandPayload::SetManualTransitionPosition { position }
            }
            Self::Commit => CommandPayload::CommitManualTransition,
            Self::Cancel => CommandPayload::CancelManualTransition,
        }
    }
}

/// One T-bar gesture. The lever, the console keys, and an external
/// controller all reduce to these, so each sends the same commands for the
/// same move (SW-001, SW-004).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TBarGesture {
    /// Start a manual transition of this kind.
    Start(ManualTransitionKind),
    /// Move the lever to `position`, first starting `kind` when no manual
    /// transition is active.
    MoveTo {
        kind: ManualTransitionKind,
        position: ManualTransitionPosition,
    },
    /// Move the active lever by this many basis points; negative reverses.
    Step(i32),
    /// Commit the active manual transition.
    Commit,
    /// Cancel the active manual transition.
    Cancel,
}

/// The intents one T-bar `gesture` sends against the replicated `desired`
/// manual transition and the session's `availability`.
#[must_use]
pub fn t_bar_intents(
    desired: ManualTransitionStatus,
    availability: ManualTransitionAvailability,
    gesture: TBarGesture,
) -> Vec<ManualTransitionIntent> {
    let current = desired_manual_position(desired);
    let active = availability.active_controls;
    match gesture {
        TBarGesture::Start(kind) if availability.start => {
            vec![ManualTransitionIntent::Start { kind }]
        }
        TBarGesture::MoveTo { position, .. } if active => {
            if position == current {
                Vec::new()
            } else {
                vec![ManualTransitionIntent::SetPosition { position }]
            }
        }
        TBarGesture::MoveTo { kind, position } if availability.start => {
            let mut intents = vec![ManualTransitionIntent::Start { kind }];
            if position != ManualTransitionPosition::START {
                intents.push(ManualTransitionIntent::SetPosition { position });
            }
            intents
        }
        TBarGesture::Step(delta) if active => {
            let target = (i32::from(current.basis_points()) + delta)
                .clamp(0, i32::from(ManualTransitionPosition::MAX));
            match u16::try_from(target)
                .ok()
                .and_then(ManualTransitionPosition::new)
            {
                Some(position) if position != current => {
                    vec![ManualTransitionIntent::SetPosition { position }]
                }
                _ => Vec::new(),
            }
        }
        TBarGesture::Commit if active => vec![ManualTransitionIntent::Commit],
        TBarGesture::Cancel if active => vec![ManualTransitionIntent::Cancel],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_types::InputId;

    use super::*;
    use crate::ActiveManualTransition;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn available() -> ManualTransitionGate {
        ManualTransitionGate {
            connection_status: StudioConnectionStatus::Ready,
            has_view: true,
            can_transition: true,
            manual_transition_in_flight: false,
            transition_in_flight: false,
        }
    }

    fn active(position: u16) -> ManualTransitionStatus {
        ManualTransitionStatus::Active(ActiveManualTransition {
            kind: ManualTransitionKind::Wipe,
            from: input(1),
            to: input(2),
            interval_start: ManualTransitionPosition::new(8_000).unwrap(),
            position: ManualTransitionPosition::new(position).unwrap(),
        })
    }

    #[test]
    fn availability_requires_ready_view_permission_and_active_state() {
        let gate = available();
        assert_eq!(
            manual_transition_availability(gate, false),
            ManualTransitionAvailability {
                start: true,
                alpha_fade_start_exposed: true,
                active_controls: false,
            }
        );
        assert_eq!(
            manual_transition_availability(gate, true),
            ManualTransitionAvailability {
                start: true,
                alpha_fade_start_exposed: true,
                active_controls: true,
            }
        );
        for (gate, refusal) in [
            (
                ManualTransitionGate {
                    connection_status: StudioConnectionStatus::Connecting,
                    ..available()
                },
                Refusal::NotReady,
            ),
            (
                ManualTransitionGate {
                    has_view: false,
                    ..available()
                },
                Refusal::NotSynchronized,
            ),
            (
                ManualTransitionGate {
                    can_transition: false,
                    ..available()
                },
                Refusal::PermissionDenied(ControlPermission::Transition),
            ),
        ] {
            assert_eq!(
                manual_transition_availability(gate, true),
                ManualTransitionAvailability {
                    start: false,
                    alpha_fade_start_exposed: true,
                    active_controls: false,
                }
            );
            assert_eq!(gate.start_refusal(), Some(refusal));
            assert_eq!(gate.active_refusal(true), Some(refusal));
        }
        let manual = ManualTransitionGate {
            manual_transition_in_flight: true,
            ..available()
        };
        assert_eq!(
            manual.start_refusal(),
            Some(Refusal::ManualTransitionInFlight)
        );
        assert_eq!(manual.active_refusal(true), None);
        let timed = ManualTransitionGate {
            transition_in_flight: true,
            ..available()
        };
        assert_eq!(timed.start_refusal(), Some(Refusal::TransitionInFlight));
        assert_eq!(timed.active_refusal(true), None);
        assert_eq!(
            available().active_refusal(false),
            Some(Refusal::NoManualActive)
        );
    }

    #[test]
    fn resolve_accepts_start_and_active_controls_and_refuses_inactive_driving() {
        let gate = available();
        assert_eq!(
            gate.resolve(
                ManualTransitionStatus::Inactive,
                ManualTransitionIntent::Start {
                    kind: ManualTransitionKind::Fade
                }
            ),
            Ok(ManualTransitionIntent::Start {
                kind: ManualTransitionKind::Fade
            })
        );
        for intent in [
            ManualTransitionIntent::SetPosition {
                position: ManualTransitionPosition::new(2_500).unwrap(),
            },
            ManualTransitionIntent::Commit,
            ManualTransitionIntent::Cancel,
        ] {
            assert_eq!(
                gate.resolve(ManualTransitionStatus::Inactive, intent),
                Err(Refusal::NoManualActive)
            );
            assert_eq!(gate.resolve(active(0), intent), Ok(intent));
        }
        let running_gate = ManualTransitionGate {
            manual_transition_in_flight: true,
            ..gate
        };
        assert_eq!(
            running_gate.resolve(
                active(0),
                ManualTransitionIntent::Start {
                    kind: ManualTransitionKind::Wipe
                }
            ),
            Err(Refusal::ManualTransitionInFlight)
        );
        assert_eq!(
            running_gate.resolve(
                active(0),
                ManualTransitionIntent::SetPosition {
                    position: ManualTransitionPosition::new(2_500).unwrap()
                }
            ),
            Ok(ManualTransitionIntent::SetPosition {
                position: ManualTransitionPosition::new(2_500).unwrap()
            })
        );
    }

    #[test]
    fn t_bar_gestures_reduce_to_the_same_exact_intents() {
        let gate = available();
        let inactive = gate.availability(false);
        let running = gate.availability(true);
        let start = ManualTransitionIntent::Start {
            kind: ManualTransitionKind::Fade,
        };
        let position = ManualTransitionIntent::SetPosition {
            position: ManualTransitionPosition::new(2_500).unwrap(),
        };
        assert_eq!(
            t_bar_intents(
                ManualTransitionStatus::Inactive,
                inactive,
                TBarGesture::Start(ManualTransitionKind::Fade)
            ),
            [start]
        );
        assert_eq!(
            t_bar_intents(
                ManualTransitionStatus::Inactive,
                inactive,
                TBarGesture::MoveTo {
                    kind: ManualTransitionKind::Fade,
                    position: ManualTransitionPosition::new(2_500).unwrap(),
                }
            ),
            [start, position]
        );
        assert_eq!(
            t_bar_intents(
                ManualTransitionStatus::Inactive,
                inactive,
                TBarGesture::MoveTo {
                    kind: ManualTransitionKind::Fade,
                    position: ManualTransitionPosition::START,
                }
            ),
            [start]
        );
        assert!(t_bar_intents(active(2_500), running, TBarGesture::Step(0)).is_empty());
        assert_eq!(
            t_bar_intents(active(2_500), running, TBarGesture::Step(1_000)),
            [ManualTransitionIntent::SetPosition {
                position: ManualTransitionPosition::new(3_500).unwrap(),
            }]
        );
        assert_eq!(
            t_bar_intents(active(2_500), running, TBarGesture::Step(-9_000)),
            [ManualTransitionIntent::SetPosition {
                position: ManualTransitionPosition::START,
            }]
        );
        assert_eq!(
            t_bar_intents(active(2_500), running, TBarGesture::Commit),
            [ManualTransitionIntent::Commit]
        );
        assert_eq!(
            t_bar_intents(active(2_500), running, TBarGesture::Cancel),
            [ManualTransitionIntent::Cancel]
        );
        assert!(
            t_bar_intents(
                ManualTransitionStatus::Inactive,
                inactive,
                TBarGesture::Commit
            )
            .is_empty()
        );
        assert_eq!(desired_manual_position(active(2_500)).basis_points(), 2_500);
        assert_eq!(
            desired_manual_position(ManualTransitionStatus::Inactive),
            ManualTransitionPosition::START
        );
    }

    #[test]
    fn adjacent_positions_coalesce_only_with_adjacent_positions_and_payloads_are_exact() {
        let first = ManualTransitionPosition::new(1_000).unwrap();
        let second = ManualTransitionPosition::new(2_000).unwrap();
        let final_position = ManualTransitionPosition::new(3_000).unwrap();
        let mut tail = ManualTransitionIntent::SetPosition { position: first };
        assert!(coalesce_adjacent(
            &mut tail,
            &ManualTransitionIntent::SetPosition { position: second }
        ));
        assert!(coalesce_adjacent(
            &mut tail,
            &ManualTransitionIntent::SetPosition {
                position: final_position
            }
        ));
        assert_eq!(
            tail,
            ManualTransitionIntent::SetPosition {
                position: final_position
            }
        );
        assert!(!coalesce_adjacent(
            &mut tail,
            &ManualTransitionIntent::Commit
        ));
        assert_eq!(
            tail.command_payload(),
            CommandPayload::SetManualTransitionPosition {
                position: final_position
            }
        );
        assert_eq!(
            ManualTransitionIntent::Start {
                kind: ManualTransitionKind::Fade
            }
            .command_payload(),
            CommandPayload::StartManualTransition {
                kind: ManualTransitionKind::Fade
            }
        );
        assert_eq!(
            ManualTransitionIntent::Commit.command_payload(),
            CommandPayload::CommitManualTransition
        );
        assert_eq!(
            ManualTransitionIntent::Cancel.command_payload(),
            CommandPayload::CancelManualTransition
        );
    }
}
