//! Pure Preview, Cut and Fade workflow state.
//!
//! This module owns the toolkit-free switching intent, session permissions,
//! refusal reasons, availability gates and coalescing policy shared by the
//! current egui shell and the upcoming Rune shell. It never reads a window,
//! draws a widget or dispatches a command: callers reduce one model view and
//! convert an accepted [`SwitchingIntent`] into a protocol payload.

use fm_protocol::{CommandPayload, WireInputId};
use fm_types::InputId;

use crate::i18n::{Locale, Msg};
use crate::{ClientView, ManualTransitionStatus};

/// Native studio connection lifecycle as presented to an operator.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StudioConnectionStatus {
    /// The native process is starting its control client.
    #[default]
    Launching,
    /// A transport connection is being established.
    Connecting,
    /// State is connected but not yet current.
    Synchronizing,
    /// State is current and operator controls are available.
    Ready,
    /// Reconnection is delayed by retry backoff.
    Backoff,
    /// No control connection is present.
    Disconnected,
    /// Connection or synchronization failed.
    Failed,
    /// The peer did not select the exact current protocol.
    ProtocolMismatch,
}

impl StudioConnectionStatus {
    /// Returns the compact uppercase label used in the studio header.
    #[must_use]
    pub const fn operator_label(self) -> &'static str {
        match self {
            Self::Launching => Msg::ConnLaunching.en(),
            Self::Connecting => Msg::ConnConnecting.en(),
            Self::Synchronizing => Msg::ConnSynchronizing.en(),
            Self::Ready => Msg::ConnReady.en(),
            Self::Backoff => Msg::ConnBackoff.en(),
            Self::Disconnected => Msg::ConnDisconnected.en(),
            Self::Failed => Msg::ConnFailed.en(),
            Self::ProtocolMismatch => Msg::ConnProtocolMismatch.en(),
        }
    }

    /// Returns whether this connection state permits production controls.
    #[must_use]
    pub const fn controls_enabled(self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// Reconnect backoff facts shown while the control connection retries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconnectStatus {
    /// One-based reconnect attempt number.
    pub attempt: u32,
    /// Delay before the next attempt in milliseconds.
    pub delay_ms: u64,
}

/// The session permission a control depends on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlPermission {
    SelectPreview,
    Transition,
    ControlAudio,
    EditProject,
}

impl ControlPermission {
    /// The English refused-permission sentence.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::SelectPreview => Msg::ReasonNoSelectPreview,
            Self::Transition => Msg::ReasonNoTransition,
            Self::ControlAudio => Msg::ReasonNoControlAudio,
            Self::EditProject => Msg::ReasonNoEditProject,
        }
    }
}

/// The session permissions granted for the active connection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent session permission gates
pub struct SessionPermissions {
    pub select_preview: bool,
    pub transition: bool,
    pub control_audio: bool,
    pub edit_project: bool,
}

impl SessionPermissions {
    /// Every permission withheld.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            select_preview: false,
            transition: false,
            control_audio: false,
            edit_project: false,
        }
    }

    /// Every permission granted.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            select_preview: true,
            transition: true,
            control_audio: true,
            edit_project: true,
        }
    }

    /// Whether `permission` is granted.
    #[must_use]
    pub const fn allows(self, permission: ControlPermission) -> bool {
        match permission {
            ControlPermission::SelectPreview => self.select_preview,
            ControlPermission::Transition => self.transition,
            ControlPermission::ControlAudio => self.control_audio,
            ControlPermission::EditProject => self.edit_project,
        }
    }
}

/// Why a control or switching intent is unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    ProtocolMismatch,
    ConnectionFailed,
    NoConnection,
    NotReady,
    NotSynchronized,
    PermissionDenied(ControlPermission),
    ManualTransitionInFlight,
    TransitionInFlight,
    NoManualActive,
    StateDisallows,
    UnknownInput(InputId),
}

impl Refusal {
    /// The typed message key for this refusal.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::ProtocolMismatch => Msg::ReasonProtocol,
            Self::ConnectionFailed => Msg::ReasonConnectionFailed,
            Self::NoConnection => Msg::ReasonNoConnection,
            Self::NotReady => Msg::ReasonNotReady,
            Self::NotSynchronized => Msg::ReasonNotSynchronized,
            Self::PermissionDenied(permission) => permission.message(),
            Self::ManualTransitionInFlight => Msg::ReasonManualInFlight,
            Self::TransitionInFlight => Msg::ReasonTransitionInFlight,
            Self::NoManualActive => Msg::ReasonNoManualActive,
            Self::StateDisallows => Msg::ReasonStateDisallows,
            Self::UnknownInput(_) => Msg::ReasonUnknownInput,
        }
    }

    /// The refusal worded in `locale`.
    #[must_use]
    pub fn text(self, locale: Locale) -> &'static str {
        locale.text(self.message())
    }

    /// The English refusal text, for `&'static str` call sites.
    #[must_use]
    pub const fn english(self) -> &'static str {
        self.message().en()
    }
}

/// A toolkit-free Preview, Cut or Fade command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SwitchingIntent {
    /// Selects an input on the Preview bus.
    SelectPreview(InputId),
    /// Performs an immediate Cut transition.
    Cut,
    /// Performs a Fade transition with a duration in frames.
    Fade { duration_frames: u32 },
}

impl SwitchingIntent {
    /// The session permission this intent needs.
    #[must_use]
    pub const fn permission(self) -> ControlPermission {
        match self {
            Self::SelectPreview(_) => ControlPermission::SelectPreview,
            Self::Cut | Self::Fade { .. } => ControlPermission::Transition,
        }
    }

    /// Whether this intent is an ordered switch command that must never be
    /// coalesced away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        true
    }

    /// The protocol payload for this accepted intent.
    #[must_use]
    pub fn command_payload(self) -> CommandPayload {
        match self {
            Self::SelectPreview(input) => CommandPayload::SelectPreview {
                input: WireInputId::from_domain(input),
            },
            Self::Cut => CommandPayload::Cut,
            Self::Fade { duration_frames } => CommandPayload::Fade { duration_frames },
        }
    }
}

/// Coalesces an adjacent switching intent when it is a replaceable value.
///
/// Preview, Cut and Fade are ordered operator commands: a Preview selection
/// before a Cut or Fade changes that transition's source, and every Cut or
/// Fade is an observable take. They are therefore never merged. The policy
/// lives here so both renderers and the worker queue agree.
#[must_use]
pub fn coalesce_adjacent(_tail: &mut SwitchingIntent, _incoming: &SwitchingIntent) -> bool {
    false
}

/// The control gates derived from one connection and model view.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent session and state gates
pub struct ControlGate {
    pub connection: StudioConnectionStatus,
    pub has_view: bool,
    pub permissions: SessionPermissions,
    pub manual_transition_in_flight: bool,
    /// A timed transition (or a scheduled take) the daemon accepted is
    /// still being realized: Cut, transitions, Preview selection, and a
    /// T-bar start are refused until it ends (Protocol 2.86).
    pub transition_in_flight: bool,
}

impl ControlGate {
    /// Builds the gate from connection state, whether a view is installed,
    /// and the granted permissions, with no transition in flight.
    #[must_use]
    pub const fn new(
        connection: StudioConnectionStatus,
        has_view: bool,
        permissions: SessionPermissions,
    ) -> Self {
        Self {
            connection,
            has_view,
            permissions,
            manual_transition_in_flight: false,
            transition_in_flight: false,
        }
    }

    /// Builds the gate from the replicated switcher, including its in-flight
    /// manual and timed transitions.
    #[must_use]
    pub const fn from_switcher(
        connection: StudioConnectionStatus,
        view: Option<&ClientView>,
        permissions: SessionPermissions,
    ) -> Self {
        Self {
            connection,
            has_view: view.is_some(),
            permissions,
            manual_transition_in_flight: match view {
                Some(view) => manual_transition_in_flight(view.switcher),
                None => false,
            },
            transition_in_flight: match view {
                Some(view) => view.switcher.bus_change_in_flight(),
                None => false,
            },
        }
    }

    /// Sets whether a manual T-bar transition is in flight.
    #[must_use]
    pub const fn with_manual_transition_in_flight(mut self, in_flight: bool) -> Self {
        self.manual_transition_in_flight = in_flight;
        self
    }

    /// Sets whether a timed transition is in flight.
    #[must_use]
    pub const fn with_transition_in_flight(mut self, in_flight: bool) -> Self {
        self.transition_in_flight = in_flight;
        self
    }

    /// The first gate that blocks `capability`, in the order an operator
    /// would fix them: connection, synchronized state, permission, then a
    /// manual or timed transition in flight.
    #[must_use]
    pub const fn control_refusal(&self, capability: ControlPermission) -> Option<Refusal> {
        match self.connection {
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
        if !self.permissions.allows(capability) {
            return Some(Refusal::PermissionDenied(capability));
        }
        if matches!(
            capability,
            ControlPermission::SelectPreview | ControlPermission::Transition
        ) {
            if self.manual_transition_in_flight {
                return Some(Refusal::ManualTransitionInFlight);
            }
            if self.transition_in_flight {
                return Some(Refusal::TransitionInFlight);
            }
        }
        None
    }

    /// Whether Preview selection is available.
    #[must_use]
    pub const fn preview_available(&self) -> bool {
        self.control_refusal(ControlPermission::SelectPreview)
            .is_none()
    }

    /// Whether automatic Cut/Fade transitions are available.
    #[must_use]
    pub const fn transition_available(&self) -> bool {
        self.control_refusal(ControlPermission::Transition)
            .is_none()
    }

    /// Resolves one switching intent against the gates and the current input
    /// list, returning the exact intent to send or the first refusal.
    ///
    /// # Errors
    ///
    /// Returns the session, transition or stale-input refusal that blocks the
    /// intent.
    pub fn resolve(
        &self,
        inputs: Option<&[InputId]>,
        intent: SwitchingIntent,
    ) -> Result<SwitchingIntent, Refusal> {
        if let Some(refusal) = self.control_refusal(intent.permission()) {
            return Err(refusal);
        }
        if let SwitchingIntent::SelectPreview(input) = intent {
            let inputs = inputs.ok_or(Refusal::NotSynchronized)?;
            if !inputs.contains(&input) {
                return Err(Refusal::UnknownInput(input));
            }
        }
        Ok(intent)
    }
}

const fn manual_transition_in_flight(switcher: crate::SwitcherState) -> bool {
    matches!(
        switcher.desired_manual_transition,
        ManualTransitionStatus::Active(_)
    ) || matches!(
        switcher.realized_manual_transition,
        ManualTransitionStatus::Active(_)
    )
}

/// The switching controls currently available.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent control availability flags
pub struct SwitchingAvailability {
    pub preview: bool,
    pub cut: bool,
    pub fade: bool,
    pub manual_start: bool,
    pub manual_active: bool,
}

/// Computes switching availability without drawing or dispatching intents.
#[must_use]
pub fn switching_availability(gate: ControlGate, manual_active: bool) -> SwitchingAvailability {
    let preview = gate.preview_available();
    let transition = gate.transition_available();
    let manual_base = gate.connection.controls_enabled()
        && gate.has_view
        && gate.permissions.allows(ControlPermission::Transition);
    SwitchingAvailability {
        preview,
        cut: transition,
        fade: transition,
        manual_start: manual_base
            && !gate.manual_transition_in_flight
            && !gate.transition_in_flight,
        manual_active: manual_base && manual_active,
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::FadeToBlackPosition;
    use fm_protocol::FadeToBlackState;

    use super::*;
    use crate::{BusSelection, SwitcherState};

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn gate(connection: StudioConnectionStatus) -> ControlGate {
        ControlGate::new(connection, true, SessionPermissions::all())
    }

    #[test]
    fn connection_states_map_to_typed_refusals() {
        assert_eq!(
            gate(StudioConnectionStatus::ProtocolMismatch)
                .control_refusal(ControlPermission::Transition),
            Some(Refusal::ProtocolMismatch)
        );
        assert_eq!(
            gate(StudioConnectionStatus::Failed).control_refusal(ControlPermission::Transition),
            Some(Refusal::ConnectionFailed)
        );
        assert_eq!(
            gate(StudioConnectionStatus::Disconnected)
                .control_refusal(ControlPermission::Transition),
            Some(Refusal::NoConnection)
        );
        for status in [
            StudioConnectionStatus::Launching,
            StudioConnectionStatus::Connecting,
            StudioConnectionStatus::Synchronizing,
            StudioConnectionStatus::Backoff,
        ] {
            assert_eq!(
                gate(status).control_refusal(ControlPermission::SelectPreview),
                Some(Refusal::NotReady)
            );
        }
        assert_eq!(
            gate(StudioConnectionStatus::Ready).control_refusal(ControlPermission::Transition),
            None
        );
        assert_eq!(
            Refusal::PermissionDenied(ControlPermission::SelectPreview).english(),
            "this session lacks the select_preview permission"
        );
        assert_eq!(
            Refusal::PermissionDenied(ControlPermission::Transition)
                .text(Locale::new(crate::i18n::Language::Spanish)),
            "esta sesión no tiene el permiso transition"
        );
    }

    #[test]
    fn gates_follow_connection_view_permission_then_in_flight_order() {
        let denied = ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::none(),
        );
        assert_eq!(
            denied.control_refusal(ControlPermission::SelectPreview),
            Some(Refusal::PermissionDenied(ControlPermission::SelectPreview))
        );
        assert_eq!(
            denied.control_refusal(ControlPermission::Transition),
            Some(Refusal::PermissionDenied(ControlPermission::Transition))
        );

        let no_view = ControlGate::new(
            StudioConnectionStatus::Ready,
            false,
            SessionPermissions::none(),
        );
        assert_eq!(
            no_view.control_refusal(ControlPermission::SelectPreview),
            Some(Refusal::NotSynchronized)
        );

        let in_flight = gate(StudioConnectionStatus::Ready).with_manual_transition_in_flight(true);
        assert_eq!(
            in_flight.control_refusal(ControlPermission::SelectPreview),
            Some(Refusal::ManualTransitionInFlight)
        );
        assert_eq!(
            in_flight.control_refusal(ControlPermission::EditProject),
            None
        );
        let timed = gate(StudioConnectionStatus::Ready).with_transition_in_flight(true);
        assert_eq!(
            timed.control_refusal(ControlPermission::Transition),
            Some(Refusal::TransitionInFlight)
        );
    }

    #[test]
    fn preview_cut_fade_resolve_exact_intents_and_refuse_stale_inputs() {
        let gate = gate(StudioConnectionStatus::Ready);
        let inputs = [input(1), input(2)];
        assert_eq!(
            gate.resolve(Some(&inputs), SwitchingIntent::SelectPreview(input(2))),
            Ok(SwitchingIntent::SelectPreview(input(2)))
        );
        assert_eq!(
            gate.resolve(Some(&inputs), SwitchingIntent::Cut),
            Ok(SwitchingIntent::Cut)
        );
        assert_eq!(
            gate.resolve(
                Some(&inputs),
                SwitchingIntent::Fade {
                    duration_frames: 42
                }
            ),
            Ok(SwitchingIntent::Fade {
                duration_frames: 42
            })
        );
        assert_eq!(
            gate.resolve(Some(&inputs), SwitchingIntent::SelectPreview(input(9))),
            Err(Refusal::UnknownInput(input(9)))
        );
        assert_eq!(
            gate.resolve(None, SwitchingIntent::SelectPreview(input(1))),
            Err(Refusal::NotSynchronized)
        );
        let denied = ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions {
                select_preview: false,
                transition: true,
                ..SessionPermissions::none()
            },
        );
        assert_eq!(
            denied.resolve(Some(&inputs), SwitchingIntent::SelectPreview(input(1))),
            Err(Refusal::PermissionDenied(ControlPermission::SelectPreview))
        );
        assert!(denied.resolve(Some(&inputs), SwitchingIntent::Cut).is_ok());
    }

    #[test]
    fn payload_and_order_policy_are_shared() {
        assert_eq!(
            SwitchingIntent::SelectPreview(input(3)).command_payload(),
            CommandPayload::SelectPreview {
                input: WireInputId::from_domain(input(3))
            }
        );
        assert_eq!(SwitchingIntent::Cut.command_payload(), CommandPayload::Cut);
        assert_eq!(
            SwitchingIntent::Fade {
                duration_frames: 17
            }
            .command_payload(),
            CommandPayload::Fade {
                duration_frames: 17
            }
        );
        let mut tail = SwitchingIntent::SelectPreview(input(1));
        assert!(!coalesce_adjacent(
            &mut tail,
            &SwitchingIntent::SelectPreview(input(1))
        ));
        assert!(!coalesce_adjacent(
            &mut tail,
            &SwitchingIntent::Fade {
                duration_frames: 10
            }
        ));
        assert!(SwitchingIntent::Cut.is_ordered());
    }

    #[test]
    fn gate_reads_replicated_switcher_in_flight_state() {
        let selection = BusSelection::new(input(1), input(2));
        let live = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        let view_switcher = SwitcherState {
            desired: selection,
            realized: BusSelection::new(input(1), input(1)),
            desired_manual_transition: ManualTransitionStatus::Inactive,
            realized_manual_transition: ManualTransitionStatus::Inactive,
            desired_fade_to_black: live,
            realized_fade_to_black: live,
            runtime_generation: Some(1),
        };
        let without_view = ControlGate::from_switcher(
            StudioConnectionStatus::Ready,
            None,
            SessionPermissions::all(),
        );
        assert!(!without_view.has_view);
        assert!(view_switcher.bus_change_in_flight());
        assert!(gate(StudioConnectionStatus::Ready).preview_available());
        assert!(
            !gate(StudioConnectionStatus::Ready)
                .with_manual_transition_in_flight(true)
                .preview_available()
        );
        let available = switching_availability(gate(StudioConnectionStatus::Ready), false);
        assert_eq!(
            available,
            SwitchingAvailability {
                preview: true,
                cut: true,
                fade: true,
                manual_start: true,
                manual_active: false,
            }
        );
        assert!(switching_availability(gate(StudioConnectionStatus::Ready), true).manual_active);
        let active = switching_availability(
            gate(StudioConnectionStatus::Ready).with_manual_transition_in_flight(true),
            true,
        );
        assert!(active.manual_active);
        assert!(!active.manual_start);
    }
}
