//! Pure Fade-to-Black workflow state.
//!
//! Fade-to-Black availability, typed refusals, intents and payload mapping
//! live here so both the current egui shell and a future Rune shell apply the
//! same session gates and target-reversal rules.

use fm_protocol::{CommandPayload, FadeToBlackPosition, FadeToBlackState};

use crate::i18n::{Arg, Locale, Msg};
use crate::switching::{ControlGate, ControlPermission, Refusal, StudioConnectionStatus};

/// Pure Fade-to-Black control availability derived from replicated state and session gates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FadeToBlackAvailability {
    pub to_black: bool,
    pub to_live: bool,
    pub duration: bool,
}

/// Session and replicated-state gates for Fade-to-Black controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent session and state gates
pub struct FadeToBlackGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub can_transition: bool,
    pub manual_transition_in_flight: bool,
    pub transition_in_flight: bool,
}

impl FadeToBlackGate {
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
            permissions: crate::switching::SessionPermissions {
                select_preview: false,
                transition: self.can_transition,
                control_audio: false,
                edit_project: false,
            },
            manual_transition_in_flight: self.manual_transition_in_flight,
            transition_in_flight: self.transition_in_flight,
        }
    }

    /// The first session or permission gate that blocks Fade-to-Black, in
    /// the same order as every other operator control.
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

    /// Computes Fade-to-Black availability from the replicated desired
    /// target without drawing or dispatching intents.
    #[must_use]
    pub const fn availability(self, desired: Option<FadeToBlackState>) -> FadeToBlackAvailability {
        let base = self.base_refusal().is_none();
        match desired {
            Some(desired) if base => FadeToBlackAvailability {
                to_black: !desired.target_active,
                to_live: desired.target_active,
                duration: true,
            },
            Some(_) | None => FadeToBlackAvailability {
                to_black: false,
                to_live: false,
                duration: false,
            },
        }
    }

    /// Resolves one Fade-to-Black intent and returns the exact intent to
    /// send, or the first refusal.
    ///
    /// An explicit target is refused while a manual T-bar is in flight (the
    /// daemon would refuse the conflicting transition), but a timed
    /// transition already in flight does not block Fade to Black. A toggle
    /// goes through the full transition gate and chooses the opposite of
    /// the latest confirmed desired target.
    ///
    /// # Errors
    ///
    /// Returns the session, permission, in-flight or already-at-target
    /// refusal.
    pub fn resolve(
        self,
        desired: Option<FadeToBlackState>,
        intent: FadeToBlackIntent,
    ) -> Result<FadeToBlackIntent, Refusal> {
        match intent {
            FadeToBlackIntent::Set {
                active,
                duration_frames,
            } => {
                if let Some(refusal) = self.base_refusal() {
                    return Err(refusal);
                }
                let Some(desired) = desired else {
                    return Err(Refusal::StateDisallows);
                };
                if self.manual_transition_in_flight {
                    return Err(Refusal::ManualTransitionInFlight);
                }
                let allowed = if active {
                    !desired.target_active
                } else {
                    desired.target_active
                };
                if !allowed {
                    return Err(Refusal::StateDisallows);
                }
                Ok(FadeToBlackIntent::Set {
                    active,
                    duration_frames,
                })
            }
            FadeToBlackIntent::Toggle { duration_frames } => {
                if let Some(refusal) = self
                    .control_gate()
                    .control_refusal(ControlPermission::Transition)
                {
                    return Err(refusal);
                }
                let Some(desired) = desired else {
                    return Err(Refusal::StateDisallows);
                };
                Ok(FadeToBlackIntent::Set {
                    active: !desired.target_active,
                    duration_frames,
                })
            }
        }
    }
}

/// Computes Fade-to-Black availability without drawing or dispatching intents.
#[must_use]
pub const fn fade_to_black_availability(
    gate: FadeToBlackGate,
    desired: Option<FadeToBlackState>,
) -> FadeToBlackAvailability {
    gate.availability(desired)
}

/// A toolkit-free Fade-to-Black operator intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FadeToBlackIntent {
    /// Requests an explicit target: black (`true`) or live (`false`).
    Set { active: bool, duration_frames: u32 },
    /// Reverses the latest confirmed desired target.
    Toggle { duration_frames: u32 },
}

/// Coalesces an adjacent Fade-to-Black intent when it is a replaceable
/// value. Each Fade or restore is an observable take, so ordered
/// Fade-to-Black commands are never merged.
#[must_use]
pub const fn coalesce_adjacent(
    _tail: &mut FadeToBlackIntent,
    _incoming: &FadeToBlackIntent,
) -> bool {
    false
}

impl FadeToBlackIntent {
    /// The duration in frames this intent requests.
    #[must_use]
    pub const fn duration_frames(self) -> u32 {
        match self {
            Self::Set {
                duration_frames, ..
            }
            | Self::Toggle { duration_frames } => duration_frames,
        }
    }

    /// The protocol payload for this intent, resolving a toggle against the
    /// latest confirmed desired target.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::NotSynchronized`] when a toggle has no desired
    /// state to reverse.
    pub fn command_payload(
        self,
        desired: Option<FadeToBlackState>,
    ) -> Result<CommandPayload, Refusal> {
        match self {
            Self::Set {
                active,
                duration_frames,
            } => Ok(CommandPayload::FadeToBlack {
                active,
                duration_frames,
            }),
            Self::Toggle { duration_frames } => {
                let desired = desired.ok_or(Refusal::NotSynchronized)?;
                Ok(CommandPayload::FadeToBlack {
                    active: !desired.target_active,
                    duration_frames,
                })
            }
        }
    }
}

/// How prominently the Fade-to-Black status line is drawn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhaseTone {
    /// Program is live and settled.
    Quiet,
    /// Program is (partly) black on air.
    Black,
    /// The desired target is not yet reflected in the realized state.
    Pending,
}

/// One-line operator summary of the realized Fade-to-Black state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FadeToBlackPhase {
    pub text: String,
    pub tone: PhaseTone,
    /// Realized black level in whole percent while not fully live.
    pub black_percent: Option<u8>,
}

/// Summarizes the realized (on-air) Fade-to-Black state, flagging a desired
/// target the daemon has not yet adopted.
#[must_use]
pub fn fade_to_black_phase(
    l: Locale,
    desired: Option<FadeToBlackState>,
    realized: Option<FadeToBlackState>,
) -> FadeToBlackPhase {
    let Some(realized) = realized else {
        return FadeToBlackPhase {
            text: l.text(Msg::FtbStateUnavailable).to_owned(),
            tone: PhaseTone::Quiet,
            black_percent: None,
        };
    };
    let numerator = u32::from(realized.position.numerator());
    #[allow(clippy::cast_possible_truncation)] // at most 100
    let percent = (numerator * 100 / FadeToBlackPosition::DENOMINATOR) as u8;
    let pending = desired.is_some_and(|desired| desired.target_active != realized.target_active);
    let percent_text = l.percent(i64::from(percent));
    let percent_arg = [("percent", Arg::Str(&percent_text))];
    let (text, tone) = match (realized.target_active, numerator) {
        (false, 0) => (l.text(Msg::FtbProgramLive).to_owned(), PhaseTone::Quiet),
        (true, n) if n == FadeToBlackPosition::DENOMINATOR => {
            (l.text(Msg::FtbProgramBlack).to_owned(), PhaseTone::Black)
        }
        (true, _) => (l.format(Msg::FtbFading, &percent_arg), PhaseTone::Black),
        (false, _) => (l.format(Msg::FtbRestoring, &percent_arg), PhaseTone::Black),
    };
    if pending {
        let requested = if desired.is_some_and(|desired| desired.target_active) {
            Msg::FtbBlackRequested
        } else {
            Msg::FtbLiveRequested
        };
        return FadeToBlackPhase {
            text: l.format(requested, &[("state", Arg::Str(&text))]),
            tone: PhaseTone::Pending,
            black_percent: (numerator > 0).then_some(percent),
        };
    }
    FadeToBlackPhase {
        text,
        tone,
        black_percent: (numerator > 0).then_some(percent),
    }
}

/// Describes a desired or realized Fade-to-Black state in the status tooltip.
#[must_use]
pub fn fade_to_black_label(l: Locale, state: Option<FadeToBlackState>) -> String {
    state.map_or_else(
        || l.text(Msg::StreamUnavailable).to_owned(),
        |state| {
            l.format(
                Msg::FtbTarget,
                &[
                    (
                        "target",
                        Arg::Str(l.text(if state.target_active {
                            Msg::FtbWordBlack
                        } else {
                            Msg::Live
                        })),
                    ),
                    (
                        "position",
                        Arg::Str(&format!(
                            "{}/{}",
                            state.position.numerator(),
                            FadeToBlackPosition::DENOMINATOR
                        )),
                    ),
                ],
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    const AVAILABLE: FadeToBlackGate = FadeToBlackGate {
        connection_status: StudioConnectionStatus::Ready,
        has_view: true,
        can_transition: true,
        manual_transition_in_flight: false,
        transition_in_flight: false,
    };

    fn state(target_active: bool, position: u16) -> FadeToBlackState {
        FadeToBlackState {
            target_active,
            position: FadeToBlackPosition::new(position),
        }
    }

    #[test]
    fn availability_enables_only_the_opposite_target_for_reversal() {
        assert_eq!(
            fade_to_black_availability(AVAILABLE, Some(state(false, 0))),
            FadeToBlackAvailability {
                to_black: true,
                to_live: false,
                duration: true,
            }
        );
        assert_eq!(
            fade_to_black_availability(AVAILABLE, Some(state(true, 30_000))),
            FadeToBlackAvailability {
                to_black: false,
                to_live: true,
                duration: true,
            }
        );
    }

    #[test]
    fn every_session_and_state_gate_disables_controls_with_typed_reasons() {
        for (gate, refusal) in [
            (
                FadeToBlackGate {
                    connection_status: StudioConnectionStatus::Connecting,
                    ..AVAILABLE
                },
                Refusal::NotReady,
            ),
            (
                FadeToBlackGate {
                    connection_status: StudioConnectionStatus::Disconnected,
                    ..AVAILABLE
                },
                Refusal::NoConnection,
            ),
            (
                FadeToBlackGate {
                    has_view: false,
                    ..AVAILABLE
                },
                Refusal::NotSynchronized,
            ),
            (
                FadeToBlackGate {
                    can_transition: false,
                    ..AVAILABLE
                },
                Refusal::PermissionDenied(ControlPermission::Transition),
            ),
        ] {
            assert_eq!(
                fade_to_black_availability(gate, Some(state(false, 0))),
                FadeToBlackAvailability {
                    to_black: false,
                    to_live: false,
                    duration: false,
                }
            );
            assert_eq!(gate.base_refusal(), Some(refusal));
        }
        assert_eq!(
            fade_to_black_availability(AVAILABLE, None),
            FadeToBlackAvailability {
                to_black: false,
                to_live: false,
                duration: false,
            }
        );
    }

    #[test]
    fn resolve_preserves_target_reversal_manual_in_flight_and_timed_transition_rules() {
        let live = Some(state(false, 0));
        assert_eq!(
            AVAILABLE.resolve(
                live,
                FadeToBlackIntent::Set {
                    active: true,
                    duration_frames: 25,
                }
            ),
            Ok(FadeToBlackIntent::Set {
                active: true,
                duration_frames: 25
            })
        );
        assert_eq!(
            AVAILABLE.resolve(
                live,
                FadeToBlackIntent::Set {
                    active: false,
                    duration_frames: 25,
                }
            ),
            Err(Refusal::StateDisallows)
        );
        assert_eq!(
            AVAILABLE.resolve(
                None,
                FadeToBlackIntent::Toggle {
                    duration_frames: 25
                }
            ),
            Err(Refusal::StateDisallows)
        );
        assert_eq!(
            AVAILABLE.resolve(
                None,
                FadeToBlackIntent::Set {
                    active: true,
                    duration_frames: 25
                }
            ),
            Err(Refusal::StateDisallows)
        );
        let manual = FadeToBlackGate {
            manual_transition_in_flight: true,
            ..AVAILABLE
        };
        assert_eq!(
            manual.resolve(
                live,
                FadeToBlackIntent::Set {
                    active: true,
                    duration_frames: 25
                }
            ),
            Err(Refusal::ManualTransitionInFlight)
        );
        let timed = FadeToBlackGate {
            transition_in_flight: true,
            ..AVAILABLE
        };
        assert!(
            timed
                .resolve(
                    live,
                    FadeToBlackIntent::Set {
                        active: true,
                        duration_frames: 25
                    }
                )
                .is_ok(),
            "a timed transition in flight does not block Fade to Black"
        );
        assert_eq!(
            timed.resolve(
                live,
                FadeToBlackIntent::Toggle {
                    duration_frames: 25
                }
            ),
            Err(Refusal::TransitionInFlight)
        );
    }

    #[test]
    fn toggle_resolves_from_the_latest_desired_target_and_payloads_are_exact() {
        let desired = Some(state(true, 10));
        assert_eq!(
            AVAILABLE.resolve(
                desired,
                FadeToBlackIntent::Toggle {
                    duration_frames: 42
                }
            ),
            Ok(FadeToBlackIntent::Set {
                active: false,
                duration_frames: 42,
            })
        );
        assert_eq!(
            FadeToBlackIntent::Toggle {
                duration_frames: 42
            }
            .command_payload(desired),
            Ok(CommandPayload::FadeToBlack {
                active: false,
                duration_frames: 42,
            })
        );
        assert_eq!(
            FadeToBlackIntent::Toggle {
                duration_frames: 42
            }
            .command_payload(Some(state(false, 0))),
            Ok(CommandPayload::FadeToBlack {
                active: true,
                duration_frames: 42,
            })
        );
        assert_eq!(
            FadeToBlackIntent::Toggle {
                duration_frames: 42
            }
            .command_payload(None),
            Err(Refusal::NotSynchronized)
        );
        assert_eq!(
            FadeToBlackIntent::Set {
                active: true,
                duration_frames: 42
            }
            .command_payload(None),
            Ok(CommandPayload::FadeToBlack {
                active: true,
                duration_frames: 42,
            })
        );
        assert_eq!(
            Refusal::ManualTransitionInFlight.text(Locale::new(Language::Spanish)),
            "hay una transición manual con T-bar en curso"
        );
    }

    #[test]
    fn ordered_fade_to_black_intents_never_coalesce() {
        let mut tail = FadeToBlackIntent::Set {
            active: true,
            duration_frames: 25,
        };
        assert!(!coalesce_adjacent(
            &mut tail,
            &FadeToBlackIntent::Toggle {
                duration_frames: 25
            }
        ));
        assert_eq!(
            tail,
            FadeToBlackIntent::Set {
                active: true,
                duration_frames: 25
            }
        );
        assert_eq!(tail.duration_frames(), 25);
    }

    #[test]
    fn phase_and_target_labels_summarize_realized_state_and_pending_target() {
        let live = state(false, 0);
        let black = state(true, 65_535);
        assert_eq!(
            fade_to_black_label(Locale::ENGLISH, Some(state(true, 40_000))),
            "TARGET BLACK @ 40000/65535"
        );
        assert_eq!(
            fade_to_black_label(Locale::ENGLISH, Some(state(false, 20_000))),
            "TARGET LIVE @ 20000/65535"
        );
        assert_eq!(fade_to_black_label(Locale::ENGLISH, None), "UNAVAILABLE");
        assert_eq!(
            fade_to_black_phase(Locale::ENGLISH, Some(live), Some(live)),
            FadeToBlackPhase {
                text: "PROGRAM LIVE".to_owned(),
                tone: PhaseTone::Quiet,
                black_percent: None,
            }
        );
        assert_eq!(
            fade_to_black_phase(Locale::ENGLISH, Some(black), Some(black)),
            FadeToBlackPhase {
                text: "PROGRAM BLACK".to_owned(),
                tone: PhaseTone::Black,
                black_percent: Some(100),
            }
        );
        let fading = fade_to_black_phase(Locale::ENGLISH, Some(black), Some(state(true, 32_768)));
        assert_eq!(fading.text, "FADING TO BLACK 50%");
        assert_eq!(fading.tone, PhaseTone::Black);
        assert_eq!(fading.black_percent, Some(50));
        let restoring =
            fade_to_black_phase(Locale::ENGLISH, Some(live), Some(state(false, 16_384)));
        assert_eq!(restoring.text, "RESTORING · 25% BLACK");
        assert_eq!(restoring.tone, PhaseTone::Black);
        let requested = fade_to_black_phase(Locale::ENGLISH, Some(black), Some(live));
        assert_eq!(requested.text, "PROGRAM LIVE · BLACK REQUESTED");
        assert_eq!(requested.tone, PhaseTone::Pending);
        assert_eq!(requested.black_percent, None);
        assert_eq!(
            fade_to_black_phase(Locale::ENGLISH, Some(live), None),
            FadeToBlackPhase {
                text: "FTB STATE UNAVAILABLE".to_owned(),
                tone: PhaseTone::Quiet,
                black_percent: None,
            }
        );
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            fade_to_black_phase(spanish, Some(live), Some(state(false, 16_384))).text,
            "RESTAURANDO · 25\u{a0}% NEGRO"
        );
        assert_eq!(
            fade_to_black_phase(spanish, Some(black), Some(live)).text,
            "PROGRAMA EN VIVO · NEGRO PEDIDO"
        );
    }
}
