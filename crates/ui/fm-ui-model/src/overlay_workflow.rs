//! Pure overlay channel workflow state.
//!
//! This module owns the toolkit-free overlay channel intents, session gates,
//! typed refusals, channel availability, exact protocol payload mapping and
//! coalescing policy shared by the current egui shell and the upcoming Rune
//! shell. It never reads a window, draws a widget or dispatches a command:
//! callers reduce the replicated [`ClientView`], resolve an accepted
//! [`OverlayIntent`] against the desired overlay state, and convert it into
//! its protocol payload.
//!
//! Every overlay command is an ordered operator command in the current
//! baseline: Take/Off are observable changes, queue commands mutate a FIFO,
//! and cycling or output-inclusion toggles derive from the latest confirmed
//! desired overlay state. The worker has no coalescing arm for any overlay
//! intent, so adjacent commands are never merged. The policy lives here so
//! both renderers and the worker queue agree.

use fm_protocol::{
    CommandPayload, OverlayBorderPreset, OverlayPositionPreset, OverlayTransitionKind, WireInputId,
    WireOutputId, WireOverlayChannelId,
};
use fm_types::{InputId, OutputId};

use crate::i18n::{Arg, Locale, Msg};
use crate::switching::{
    ControlGate, ControlPermission, Refusal, SessionPermissions, StudioConnectionStatus,
};
use crate::{ClientView, OverlayStatus};

/// Number of independently controlled overlay channels.
pub const OVERLAY_CHANNEL_COUNT: usize = 8;
/// Largest number of sources one overlay queue holds.
pub const MAX_OVERLAY_QUEUE_DEPTH: usize = 64;
/// Shortest accepted overlay transition duration in frames.
pub const MIN_OVERLAY_TRANSITION_DURATION_FRAMES: u32 = 1;
/// Longest accepted overlay transition duration in frames.
pub const MAX_OVERLAY_TRANSITION_DURATION_FRAMES: u32 = 3_600;

/// Session gates for overlay channel controls.
///
/// Every overlay mutation is authorized by the `transition` permission and
/// requires a ready connection plus a synchronized view. Overlay commands are
/// frame-boundary mutations independent of an active Program transition, so
/// manual and timed transition in-flight gates do not block them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlayGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub can_transition: bool,
}

impl OverlayGate {
    /// Builds the gate from the shared switching control gate, discarding
    /// transition in-flight state that overlay commands do not depend on.
    #[must_use]
    pub const fn from_control(gate: ControlGate) -> Self {
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            can_transition: gate.permissions.transition,
        }
    }

    /// The shared switching gate this adapter represents; overlay controls
    /// ignore manual and timed transition in-flight state.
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
            manual_transition_in_flight: false,
            transition_in_flight: false,
        }
    }

    /// The first gate that blocks a control needing `permission`, in the
    /// order an operator would fix them: connection, synchronized state, then
    /// the session grant. Overlay controls only use `transition`; the other
    /// permissions are treated as denied.
    #[must_use]
    pub const fn permission_refusal(self, permission: ControlPermission) -> Option<Refusal> {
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
        let allowed = match permission {
            ControlPermission::Transition => self.can_transition,
            ControlPermission::SelectPreview
            | ControlPermission::ControlAudio
            | ControlPermission::EditProject => false,
        };
        if !allowed {
            return Some(Refusal::PermissionDenied(permission));
        }
        None
    }

    /// The first session gate that refuses overlay controls.
    #[must_use]
    pub const fn base_refusal(self) -> Option<Refusal> {
        self.permission_refusal(ControlPermission::Transition)
    }

    /// The first session gate that refuses `intent`.
    #[must_use]
    pub const fn intent_refusal(self, intent: OverlayIntent) -> Option<Refusal> {
        self.permission_refusal(intent.permission())
    }

    /// Per-channel overlay availability from the session gates and the
    /// replicated desired and confirmed overlay state.
    #[must_use]
    pub fn channel_availability(
        self,
        view: Option<&ClientView>,
        channel: WireOverlayChannelId,
    ) -> OverlayChannelAvailability {
        let Some(view) = view else {
            return OverlayChannelAvailability::unavailable();
        };
        let Some(desired) = view
            .desired_overlays
            .iter()
            .find(|overlay| overlay.channel == channel.number())
        else {
            return OverlayChannelAvailability::unavailable();
        };
        let confirmed_active = view
            .realized_overlays
            .iter()
            .any(|overlay| overlay.channel == channel.number() && overlay.active);
        let base = self.base_refusal().is_none();
        let preview = preview_source(Some(view));
        let desired_active = desired.active;
        OverlayChannelAvailability {
            desired_active,
            confirmed_active,
            take: base && preview.is_some(),
            update: base && overlay_update_available(Some(desired), preview),
            off: base && desired_active,
            queue: base
                && preview.is_some()
                && overlay_queue_has_room(desired.queued_sources.len()),
            next: base && !desired.queued_sources.is_empty(),
            transition: base,
            position: base,
            border: base,
            outputs: base && !view.outputs.is_empty(),
        }
    }

    /// Resolves one overlay intent against the session gates, desired overlay
    /// state and replicated input/output rosters, returning the exact intent
    /// to send or the first refusal.
    ///
    /// # Errors
    ///
    /// Returns the session, synchronization, permission, unknown-channel,
    /// unknown-input, unknown-output, duration or desired-state refusal that
    /// blocks the intent.
    pub fn resolve(
        self,
        view: Option<&ClientView>,
        intent: OverlayIntent,
    ) -> Result<OverlayIntent, OverlayRefusal> {
        if let Some(refusal) = self.intent_refusal(intent) {
            return Err(OverlayRefusal::Session(refusal));
        }
        let view = view.ok_or(OverlayRefusal::Session(Refusal::NotSynchronized))?;
        let channel = intent.channel();
        let desired = desired_overlay_in_view(view, channel)?;
        match intent {
            OverlayIntent::TakeOverlay { source, .. } => require_input(view, source)?,
            OverlayIntent::UpdateOverlay { source, .. } => {
                require_input(view, source)?;
                if !overlay_update_available(Some(desired), Some(source)) {
                    return Err(OverlayRefusal::UpdateUnavailable);
                }
            }
            OverlayIntent::OverlayOff { .. } => {
                if !desired.active {
                    return Err(OverlayRefusal::AlreadyOff);
                }
            }
            OverlayIntent::CycleOverlayTransition {
                duration_frames, ..
            }
            | OverlayIntent::SetOverlayTransition {
                duration_frames, ..
            } => validate_transition_duration(duration_frames)?,
            OverlayIntent::CycleOverlayPosition { .. }
            | OverlayIntent::CycleOverlayBorder { .. } => {}
            OverlayIntent::QueueOverlay { source, .. } => {
                require_input(view, source)?;
                if !overlay_queue_has_room(desired.queued_sources.len()) {
                    return Err(OverlayRefusal::QueueFull(channel));
                }
            }
            OverlayIntent::TakeNextOverlay { .. } => {
                if desired.queued_sources.is_empty() {
                    return Err(OverlayRefusal::QueueEmpty(channel));
                }
            }
            OverlayIntent::ToggleOverlayOutput { output, .. } => require_output(view, output)?,
        }
        Ok(intent)
    }

    /// Resolves the profile key's overlay toggle for `channel`: Off while
    /// the desired channel is active, else Take with the desired Preview
    /// source.
    ///
    /// # Errors
    ///
    /// Returns the session, synchronization, unknown-channel, missing-preview
    /// or state refusal that blocks the toggle.
    pub fn toggle_intent(
        self,
        view: Option<&ClientView>,
        channel: WireOverlayChannelId,
    ) -> Result<OverlayIntent, OverlayRefusal> {
        if let Some(refusal) = self.base_refusal() {
            return Err(OverlayRefusal::Session(refusal));
        }
        let view = view.ok_or(OverlayRefusal::Session(Refusal::NotSynchronized))?;
        let desired = desired_overlay_in_view(view, channel)?;
        let intent = if desired.active {
            OverlayIntent::OverlayOff { channel }
        } else {
            let source = preview_source(Some(view)).ok_or(OverlayRefusal::NoPreviewSource)?;
            OverlayIntent::TakeOverlay { channel, source }
        };
        self.resolve(Some(view), intent)
    }
}

/// Per-channel overlay availability derived from session gates and desired
/// and confirmed state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent availability flags
pub struct OverlayChannelAvailability {
    pub desired_active: bool,
    pub confirmed_active: bool,
    pub take: bool,
    pub update: bool,
    pub off: bool,
    pub queue: bool,
    pub next: bool,
    pub transition: bool,
    pub position: bool,
    pub border: bool,
    pub outputs: bool,
}

impl OverlayChannelAvailability {
    const fn unavailable() -> Self {
        Self {
            desired_active: false,
            confirmed_active: false,
            take: false,
            update: false,
            off: false,
            queue: false,
            next: false,
            transition: false,
            position: false,
            border: false,
            outputs: false,
        }
    }
}

/// Computes per-channel overlay availability without drawing or dispatching
/// intents.
#[must_use]
pub fn overlay_channel_availability(
    gate: OverlayGate,
    view: Option<&ClientView>,
    channel: WireOverlayChannelId,
) -> OverlayChannelAvailability {
    gate.channel_availability(view, channel)
}

/// Resolves the profile key's overlay toggle for `channel`: Off while the
/// desired channel is active, else Take with the desired Preview source.
///
/// # Errors
///
/// Returns the session, synchronization, unknown-channel, missing-preview or
/// state refusal that blocks the toggle.
pub fn toggle_intent(
    gate: OverlayGate,
    view: Option<&ClientView>,
    channel: WireOverlayChannelId,
) -> Result<OverlayIntent, OverlayRefusal> {
    gate.toggle_intent(view, channel)
}

/// Why an overlay control or intent is unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverlayRefusal {
    /// Connection, synchronization or permission gate from the shared
    /// switching gate.
    Session(Refusal),
    /// The view carries no desired state for the addressed channel.
    UnknownChannel(WireOverlayChannelId),
    /// The source input is not in the replicated input roster.
    UnknownInput(InputId),
    /// The output is not in the replicated output roster.
    UnknownOutput(OutputId),
    /// No valid Preview source is selected.
    NoPreviewSource,
    /// The overlay channel is already off.
    AlreadyOff,
    /// The channel is off or already shows the requested source.
    UpdateUnavailable,
    /// The overlay queue already holds the maximum number of sources.
    QueueFull(WireOverlayChannelId),
    /// The overlay queue has no source to take.
    QueueEmpty(WireOverlayChannelId),
    /// The transition duration is outside the supported frame range.
    InvalidTransitionDuration { duration_frames: u32, maximum: u32 },
}

impl OverlayRefusal {
    /// The typed message key for this refusal.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::Session(refusal) => refusal.message(),
            Self::UnknownInput(_) => Msg::ReasonUnknownInput,
            Self::NoPreviewSource => Msg::ReasonNoPreviewSource,
            Self::AlreadyOff => Msg::ReasonOverlayAlreadyOff,
            Self::UpdateUnavailable => Msg::ReasonOverlayUpdate,
            Self::QueueEmpty(_) => Msg::ReasonOverlayQueueEmpty,
            Self::UnknownChannel(_)
            | Self::UnknownOutput(_)
            | Self::QueueFull(_)
            | Self::InvalidTransitionDuration { .. } => Msg::ReasonStateDisallows,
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

impl From<Refusal> for OverlayRefusal {
    fn from(refusal: Refusal) -> Self {
        Self::Session(refusal)
    }
}

/// A toolkit-free overlay channel operator intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverlayIntent {
    /// Takes `source` on one overlay channel.
    TakeOverlay {
        channel: WireOverlayChannelId,
        source: InputId,
    },
    /// Replaces the source of one active overlay channel.
    UpdateOverlay {
        channel: WireOverlayChannelId,
        source: InputId,
    },
    /// Removes one overlay channel from Program.
    OverlayOff { channel: WireOverlayChannelId },
    /// Steps one overlay channel to the next transition kind.
    CycleOverlayTransition {
        channel: WireOverlayChannelId,
        duration_frames: u32,
    },
    /// Sets one overlay channel's transition kind.
    SetOverlayTransition {
        channel: WireOverlayChannelId,
        transition: OverlayTransitionKind,
        duration_frames: u32,
    },
    /// Cycles one overlay channel's position preset.
    CycleOverlayPosition { channel: WireOverlayChannelId },
    /// Cycles one overlay channel's border preset.
    CycleOverlayBorder { channel: WireOverlayChannelId },
    /// Appends `source` to one overlay queue.
    QueueOverlay {
        channel: WireOverlayChannelId,
        source: InputId,
    },
    /// Takes and removes the head of one overlay queue.
    TakeNextOverlay { channel: WireOverlayChannelId },
    /// Toggles one overlay channel's inclusion on one configured output.
    ToggleOverlayOutput {
        channel: WireOverlayChannelId,
        output: OutputId,
    },
}

impl OverlayIntent {
    /// The overlay channel this intent addresses.
    #[must_use]
    pub const fn channel(self) -> WireOverlayChannelId {
        match self {
            Self::TakeOverlay { channel, .. }
            | Self::UpdateOverlay { channel, .. }
            | Self::OverlayOff { channel }
            | Self::CycleOverlayTransition { channel, .. }
            | Self::SetOverlayTransition { channel, .. }
            | Self::CycleOverlayPosition { channel }
            | Self::CycleOverlayBorder { channel }
            | Self::QueueOverlay { channel, .. }
            | Self::TakeNextOverlay { channel }
            | Self::ToggleOverlayOutput { channel, .. } => channel,
        }
    }

    /// The session permission this intent needs.
    #[must_use]
    pub const fn permission(self) -> ControlPermission {
        ControlPermission::Transition
    }

    /// Whether this intent is an ordered command that must never be
    /// coalesced away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        true
    }

    /// The exact protocol payload for this accepted intent against `view`.
    ///
    /// Direct commands keep their explicit source. Preset cycling and output
    /// inclusion toggling derive their payload from the latest desired
    /// overlay state, so repeated clicks remain cumulative before dispatch.
    ///
    /// # Errors
    ///
    /// Returns the synchronization, unknown-channel, unknown-input,
    /// unknown-output or invalid-duration refusal that blocks payload
    /// resolution.
    pub fn command_payload(
        self,
        view: Option<&ClientView>,
    ) -> Result<CommandPayload, OverlayRefusal> {
        let view = view.ok_or(OverlayRefusal::Session(Refusal::NotSynchronized))?;
        let channel = self.channel();
        let overlay = desired_overlay_in_view(view, channel)?;
        match self {
            Self::TakeOverlay { channel, source } => {
                require_input(view, source)?;
                Ok(CommandPayload::TakeOverlay {
                    channel,
                    source: WireInputId::from_domain(source),
                })
            }
            Self::UpdateOverlay { channel, source } => {
                require_input(view, source)?;
                Ok(CommandPayload::UpdateOverlay {
                    channel,
                    source: WireInputId::from_domain(source),
                })
            }
            Self::OverlayOff { channel } => Ok(CommandPayload::OverlayOff { channel }),
            Self::CycleOverlayTransition {
                channel,
                duration_frames,
            } => {
                validate_transition_duration(duration_frames)?;
                Ok(CommandPayload::ConfigureOverlayTransition {
                    channel,
                    transition: next_overlay_transition(overlay.transition),
                    duration_frames,
                })
            }
            Self::SetOverlayTransition {
                channel,
                transition,
                duration_frames,
            } => {
                validate_transition_duration(duration_frames)?;
                Ok(CommandPayload::ConfigureOverlayTransition {
                    channel,
                    transition,
                    duration_frames,
                })
            }
            Self::CycleOverlayPosition { channel } => {
                Ok(CommandPayload::ConfigureOverlayAppearance {
                    channel,
                    position: next_overlay_position(overlay.position),
                    border: overlay.border,
                })
            }
            Self::CycleOverlayBorder { channel } => {
                Ok(CommandPayload::ConfigureOverlayAppearance {
                    channel,
                    position: overlay.position,
                    border: next_overlay_border(overlay.border),
                })
            }
            Self::QueueOverlay { channel, source } => {
                require_input(view, source)?;
                Ok(CommandPayload::QueueOverlay {
                    channel,
                    source: WireInputId::from_domain(source),
                })
            }
            Self::TakeNextOverlay { channel } => Ok(CommandPayload::TakeNextOverlay { channel }),
            Self::ToggleOverlayOutput { channel, output } => {
                let included = desired_overlay_output_included(Some(view), channel, output)?;
                Ok(CommandPayload::SetOverlayOutputInclusion {
                    channel,
                    output: WireOutputId::from_domain(output),
                    included: !included,
                })
            }
        }
    }
}

/// The overlay transition after `kind` in operator order, wrapping from
/// `Merge` back to `Cut`.
#[must_use]
pub const fn next_overlay_transition(kind: OverlayTransitionKind) -> OverlayTransitionKind {
    match kind {
        OverlayTransitionKind::Cut => OverlayTransitionKind::Fade,
        OverlayTransitionKind::Fade => OverlayTransitionKind::Wipe,
        OverlayTransitionKind::Wipe => OverlayTransitionKind::VerticalWipe,
        OverlayTransitionKind::VerticalWipe => OverlayTransitionKind::Slide,
        OverlayTransitionKind::Slide => OverlayTransitionKind::VerticalSlide,
        OverlayTransitionKind::VerticalSlide => OverlayTransitionKind::Zoom,
        OverlayTransitionKind::Zoom => OverlayTransitionKind::Fly,
        OverlayTransitionKind::Fly => OverlayTransitionKind::FlyRotate,
        OverlayTransitionKind::FlyRotate => OverlayTransitionKind::Cube,
        OverlayTransitionKind::Cube => OverlayTransitionKind::CubeZoom,
        OverlayTransitionKind::CubeZoom => OverlayTransitionKind::CrossZoom,
        OverlayTransitionKind::CrossZoom => OverlayTransitionKind::Merge,
        OverlayTransitionKind::Merge => OverlayTransitionKind::Cut,
    }
}

/// The overlay position preset after `position`, wrapping from
/// `BottomRight` back to `FullFrame`.
#[must_use]
pub const fn next_overlay_position(position: OverlayPositionPreset) -> OverlayPositionPreset {
    match position {
        OverlayPositionPreset::FullFrame => OverlayPositionPreset::TopLeft,
        OverlayPositionPreset::TopLeft => OverlayPositionPreset::TopRight,
        OverlayPositionPreset::TopRight => OverlayPositionPreset::BottomLeft,
        OverlayPositionPreset::BottomLeft => OverlayPositionPreset::BottomRight,
        OverlayPositionPreset::BottomRight => OverlayPositionPreset::FullFrame,
    }
}

/// The overlay border preset after `border`, wrapping from `ThickWhite`
/// back to `None`.
#[must_use]
pub const fn next_overlay_border(border: OverlayBorderPreset) -> OverlayBorderPreset {
    match border {
        OverlayBorderPreset::None => OverlayBorderPreset::ThinWhite,
        OverlayBorderPreset::ThinWhite => OverlayBorderPreset::ThickWhite,
        OverlayBorderPreset::ThickWhite => OverlayBorderPreset::None,
    }
}

/// Coalesces an adjacent overlay intent when it is a replaceable value.
///
/// Every overlay intent is an ordered operator command: Take/Off are
/// observable changes, queue commands mutate a FIFO, and cycling or toggling
/// actions resolve from the confirmed desired state. They are therefore never
/// merged. The policy lives here so both renderers and the worker queue
/// agree.
#[must_use]
pub const fn coalesce_adjacent(_tail: &mut OverlayIntent, _incoming: &OverlayIntent) -> bool {
    false
}

/// Whether `depth` is within the protocol's overlay queue bound.
#[must_use]
pub const fn overlay_queue_depth_valid(depth: usize) -> bool {
    depth <= MAX_OVERLAY_QUEUE_DEPTH
}

/// Whether a channel already holding `depth` queued sources can accept one
/// more source.
#[must_use]
pub const fn overlay_queue_has_room(depth: usize) -> bool {
    depth < MAX_OVERLAY_QUEUE_DEPTH
}

/// The desired state of `channel` in the latest synchronized view.
///
/// # Errors
///
/// Returns [`OverlayRefusal::Session`] with [`Refusal::NotSynchronized`] when
/// no view is installed, or [`OverlayRefusal::UnknownChannel`] when the view
/// carries no desired state for `channel`.
pub fn desired_overlay(
    view: Option<&ClientView>,
    channel: WireOverlayChannelId,
) -> Result<&OverlayStatus, OverlayRefusal> {
    let view = view.ok_or(OverlayRefusal::Session(Refusal::NotSynchronized))?;
    desired_overlay_in_view(view, channel)
}

/// The daemon's last confirmed state of `channel`, when the view carries one.
///
/// # Errors
///
/// Returns [`OverlayRefusal::Session`] with [`Refusal::NotSynchronized`] when
/// no view is installed.
pub fn realized_overlay(
    view: Option<&ClientView>,
    channel: WireOverlayChannelId,
) -> Result<Option<&OverlayStatus>, OverlayRefusal> {
    let view = view.ok_or(OverlayRefusal::Session(Refusal::NotSynchronized))?;
    Ok(view
        .realized_overlays
        .iter()
        .find(|overlay| overlay.channel == channel.number()))
}

/// Whether `channel` includes `output` in the latest desired overlay state.
///
/// # Errors
///
/// Returns the synchronization, unknown-channel or unknown-output refusal.
pub fn desired_overlay_output_included(
    view: Option<&ClientView>,
    channel: WireOverlayChannelId,
    output: OutputId,
) -> Result<bool, OverlayRefusal> {
    let view = view.ok_or(OverlayRefusal::Session(Refusal::NotSynchronized))?;
    let overlay = desired_overlay_in_view(view, channel)?;
    require_output(view, output)?;
    Ok(overlay.included_outputs.contains(&output))
}

/// The source inputs waiting in `channel`'s queue, oldest first.
///
/// # Errors
///
/// Returns the synchronization or unknown-channel refusal.
pub fn queued_sources(
    view: Option<&ClientView>,
    channel: WireOverlayChannelId,
) -> Result<&[InputId], OverlayRefusal> {
    Ok(&desired_overlay(view, channel)?.queued_sources)
}

/// The number of sources waiting in `channel`'s queue.
///
/// # Errors
///
/// Returns the synchronization or unknown-channel refusal.
pub fn queue_depth(
    view: Option<&ClientView>,
    channel: WireOverlayChannelId,
) -> Result<usize, OverlayRefusal> {
    let sources = queued_sources(view, channel)?;
    Ok(sources.len())
}

/// The Preview input a channel Take, Update, Queue or toggle would use, when
/// the synchronized view contains it.
#[must_use]
pub fn preview_source(view: Option<&ClientView>) -> Option<InputId> {
    let view = view?;
    let preview = view.switcher.desired.preview;
    view.inputs.contains(&preview).then_some(preview)
}

/// Whether one overlay channel's Update control is available from its desired
/// state and Preview source: the channel must be on and not already showing
/// `source`.
#[must_use]
pub fn overlay_update_available(desired: Option<&OverlayStatus>, source: Option<InputId>) -> bool {
    let Some(desired) = desired else {
        return false;
    };
    let Some(source) = source else {
        return false;
    };
    desired.active && desired.source != Some(source)
}

fn desired_overlay_in_view(
    view: &ClientView,
    channel: WireOverlayChannelId,
) -> Result<&OverlayStatus, OverlayRefusal> {
    view.desired_overlays
        .iter()
        .find(|overlay| overlay.channel == channel.number())
        .ok_or(OverlayRefusal::UnknownChannel(channel))
}

fn require_input(view: &ClientView, input: InputId) -> Result<(), OverlayRefusal> {
    if view.inputs.contains(&input) {
        Ok(())
    } else {
        Err(OverlayRefusal::UnknownInput(input))
    }
}

fn require_output(view: &ClientView, output: OutputId) -> Result<(), OverlayRefusal> {
    if view
        .outputs
        .iter()
        .any(|candidate| candidate.output == output)
    {
        Ok(())
    } else {
        Err(OverlayRefusal::UnknownOutput(output))
    }
}

const fn validate_transition_duration(duration_frames: u32) -> Result<(), OverlayRefusal> {
    if duration_frames < MIN_OVERLAY_TRANSITION_DURATION_FRAMES
        || duration_frames > MAX_OVERLAY_TRANSITION_DURATION_FRAMES
    {
        Err(OverlayRefusal::InvalidTransitionDuration {
            duration_frames,
            maximum: MAX_OVERLAY_TRANSITION_DURATION_FRAMES,
        })
    } else {
        Ok(())
    }
}

/// The overlay card's diagnostic line in the console language: the desired
/// state beside the daemon's last confirmation, with each source named by
/// `name`.
#[must_use]
pub fn overlay_diag_line(
    l: Locale,
    channel: u8,
    desired: Option<&OverlayStatus>,
    confirmed: Option<&OverlayStatus>,
    name: impl Fn(InputId) -> String,
) -> String {
    l.format(
        Msg::OverlayDiagLine,
        &[
            ("channel", Arg::Plain(u64::from(channel))),
            ("desired", Arg::Str(&overlay_diag_state(l, desired, &name))),
            (
                "confirmed",
                Arg::Str(&overlay_diag_state(l, confirmed, &name)),
            ),
        ],
    )
}

/// The position preset key label.
#[must_use]
pub const fn overlay_position_label(position: OverlayPositionPreset) -> Msg {
    match position {
        OverlayPositionPreset::FullFrame => Msg::PositionFull,
        OverlayPositionPreset::TopLeft => Msg::PositionTopLeft,
        OverlayPositionPreset::TopRight => Msg::PositionTopRight,
        OverlayPositionPreset::BottomLeft => Msg::PositionBottomLeft,
        OverlayPositionPreset::BottomRight => Msg::PositionBottomRight,
    }
}

/// The border preset key label.
#[must_use]
pub const fn overlay_border_label(border: OverlayBorderPreset) -> Msg {
    match border {
        OverlayBorderPreset::None => Msg::BorderNone,
        OverlayBorderPreset::ThinWhite => Msg::BorderThin,
        OverlayBorderPreset::ThickWhite => Msg::BorderThick,
    }
}

fn overlay_diag_state(
    l: Locale,
    status: Option<&OverlayStatus>,
    name: &impl Fn(InputId) -> String,
) -> String {
    let Some(status) = status else {
        return l.text(Msg::OverlayDiagUnavailable).to_owned();
    };
    l.format(
        Msg::OverlayDiagState,
        &[
            (
                "source",
                Arg::Str(
                    &status
                        .source
                        .map_or_else(|| l.text(Msg::None).to_owned(), name),
                ),
            ),
            (
                "active",
                Arg::Str(l.text(if status.active {
                    Msg::OverlayDiagActive
                } else {
                    Msg::OverlayDiagInactive
                })),
            ),
            ("opacity", Arg::Plain(u64::from(status.opacity))),
            ("queued", Arg::from(status.queued_sources.len())),
            (
                "position",
                Arg::Str(
                    &l.text(overlay_position_label(status.position))
                        .to_lowercase(),
                ),
            ),
            (
                "border",
                Arg::Str(&l.text(overlay_border_label(status.border)).to_lowercase()),
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        EngineIdentity, FadeToBlackPosition, FadeToBlackState, TransitionFavoriteStatus,
    };
    use fm_types::ProjectId;

    use super::*;
    use crate::command_queue::{PendingQueue, QueueFull};
    use crate::i18n::Language;
    use crate::{
        BusSelection, EditLocks, ManualTransitionStatus, OutputStatus, ProjectCursor, SwitcherState,
    };

    const AVAILABLE: OverlayGate = OverlayGate {
        connection_status: StudioConnectionStatus::Ready,
        has_view: true,
        can_transition: true,
    };

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn output(value: u128) -> OutputId {
        OutputId::new(NonZeroU128::new(value).unwrap())
    }

    fn channel(number: u8) -> WireOverlayChannelId {
        WireOverlayChannelId::new(number).unwrap()
    }

    fn overlay(number: u8) -> OverlayStatus {
        OverlayStatus {
            channel: number,
            source: None,
            active: false,
            opacity: 0,
            transition: OverlayTransitionKind::Cut,
            duration_frames: 1,
            position: OverlayPositionPreset::FullFrame,
            border: OverlayBorderPreset::None,
            queued_sources: Vec::new(),
            included_outputs: Vec::new(),
        }
    }

    fn overlays() -> Vec<OverlayStatus> {
        (1..=8).map(overlay).collect()
    }

    fn fixture_outputs() -> Vec<OutputStatus> {
        vec![
            OutputStatus {
                output: output(1),
                name: "Main".into(),
                aux_bus: None,
                mix_minus: None,
            },
            OutputStatus {
                output: output(2),
                name: "Alt".into(),
                aux_bus: None,
                mix_minus: None,
            },
        ]
    }

    #[allow(clippy::too_many_lines)] // one complete deterministic replicated view
    fn fixture_view() -> ClientView {
        let inputs = vec![input(1), input(2), input(3)];
        let selection = BusSelection::new(input(1), input(2));
        let live = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        ClientView {
            cursor: ProjectCursor {
                project_id: ProjectId::new(NonZeroU128::new(1).unwrap()),
                engine: EngineIdentity {
                    engine_id: "e".into(),
                    state_epoch: 1,
                    log_id: "l".into(),
                },
                revision: Revision::new(1),
            },
            show_name: "Show".into(),
            inputs: inputs.clone(),
            input_names: vec!["One".into(), "Two".into(), "Three".into()],
            outputs: fixture_outputs(),
            input_audio_strips: Vec::new(),
            stingers: Vec::new(),
            streams: Vec::new(),
            recordings: Vec::new(),
            desired_overlays: overlays(),
            realized_overlays: overlays(),
            switcher: SwitcherState {
                desired: selection,
                realized: selection,
                desired_manual_transition: ManualTransitionStatus::Inactive,
                realized_manual_transition: ManualTransitionStatus::Inactive,
                desired_fade_to_black: live,
                realized_fade_to_black: live,
                runtime_generation: Some(1),
            },
            edit_locks: EditLocks::default(),
            edit_history: fm_protocol::EditHistoryStatus::EMPTY,
            transition_favorites: TransitionFavoriteStatus::defaults(),
            input_lifecycle: inputs
                .iter()
                .map(|_| crate::InputLifecycleStatus::default())
                .collect(),
            input_categories: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: fm_protocol::FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            scope_monitor: fm_protocol::WireScopeMonitorSettings::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: Vec::new(),
            frozen_inputs: Vec::new(),
            display_outputs: Vec::new(),
            display_output_states: Vec::new(),
            display_inventory: None,
            network_streams: Vec::new(),
            capture_inputs: Vec::new(),
            capture_inventory: None,
            system_audio_inputs: Vec::new(),
            system_audio_inventory: None,
            audio_output_inventory: None,
            web_access: None,
            still_inputs: BTreeMap::new(),
            paged: BTreeMap::new(),
            screen_capture_inputs: Vec::new(),
            screen_capture_inventory: None,
            stream_targets: Vec::new(),
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    fn gate(connection_status: StudioConnectionStatus) -> OverlayGate {
        OverlayGate {
            connection_status,
            ..AVAILABLE
        }
    }

    fn desired_mut(view: &mut ClientView, number: u8) -> &mut OverlayStatus {
        view.desired_overlays
            .iter_mut()
            .find(|overlay| overlay.channel == number)
            .unwrap()
    }

    fn realized_mut(view: &mut ClientView, number: u8) -> &mut OverlayStatus {
        view.realized_overlays
            .iter_mut()
            .find(|overlay| overlay.channel == number)
            .unwrap()
    }

    #[test]
    fn fixture_is_deterministic_and_covers_every_channel_and_output() {
        let first = fixture_view();
        let second = fixture_view();
        assert_eq!(first, second);
        assert_eq!(first.desired_overlays.len(), OVERLAY_CHANNEL_COUNT);
        assert_eq!(
            first
                .desired_overlays
                .iter()
                .map(|overlay| overlay.channel)
                .collect::<Vec<_>>(),
            (1_u8..=8).collect::<Vec<_>>()
        );
        assert_eq!(first.realized_overlays, first.desired_overlays);
        assert_eq!(first.inputs, vec![input(1), input(2), input(3)]);
        assert_eq!(first.switcher.desired.preview, input(2));
        assert_eq!(
            first
                .outputs
                .iter()
                .map(|output| output.output)
                .collect::<Vec<_>>(),
            vec![output(1), output(2)]
        );
        assert_eq!(preview_source(Some(&first)), Some(input(2)));
        assert_eq!(preview_source(None), None);
    }

    #[test]
    fn gates_follow_connection_view_and_permission_in_operator_order() {
        let view = fixture_view();
        let channel = channel(4);
        let intent = OverlayIntent::OverlayOff { channel };
        for (connection_status, refusal) in [
            (
                StudioConnectionStatus::ProtocolMismatch,
                Refusal::ProtocolMismatch,
            ),
            (StudioConnectionStatus::Failed, Refusal::ConnectionFailed),
            (StudioConnectionStatus::Disconnected, Refusal::NoConnection),
            (StudioConnectionStatus::Launching, Refusal::NotReady),
            (StudioConnectionStatus::Connecting, Refusal::NotReady),
            (StudioConnectionStatus::Synchronizing, Refusal::NotReady),
            (StudioConnectionStatus::Backoff, Refusal::NotReady),
        ] {
            let gate = gate(connection_status);
            assert_eq!(gate.base_refusal(), Some(refusal));
            assert_eq!(
                gate.resolve(Some(&view), intent),
                Err(OverlayRefusal::Session(refusal))
            );
        }

        let no_view = OverlayGate {
            has_view: false,
            ..AVAILABLE
        };
        assert_eq!(no_view.base_refusal(), Some(Refusal::NotSynchronized));
        assert_eq!(
            no_view.resolve(Some(&view), intent),
            Err(OverlayRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            AVAILABLE.resolve(None, intent),
            Err(OverlayRefusal::Session(Refusal::NotSynchronized))
        );

        let no_permission = OverlayGate {
            can_transition: false,
            ..AVAILABLE
        };
        for permission in [
            ControlPermission::SelectPreview,
            ControlPermission::Transition,
            ControlPermission::ControlAudio,
            ControlPermission::EditProject,
        ] {
            assert_eq!(
                no_permission.permission_refusal(permission),
                Some(Refusal::PermissionDenied(permission))
            );
        }
        assert_eq!(
            no_permission.resolve(Some(&view), intent),
            Err(OverlayRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );

        let control = ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        )
        .with_manual_transition_in_flight(true)
        .with_transition_in_flight(true);
        let overlay_gate = OverlayGate::from_control(control);
        assert_eq!(overlay_gate, AVAILABLE);
        let round_trip = overlay_gate.control_gate();
        assert_eq!(round_trip.connection, StudioConnectionStatus::Ready);
        assert!(round_trip.has_view);
        assert!(round_trip.permissions.transition);
        assert!(!round_trip.manual_transition_in_flight);
        assert!(!round_trip.transition_in_flight);
    }

    #[test]
    fn refusal_messages_reuse_overlay_and_switching_catalog_keys() {
        assert_eq!(
            OverlayRefusal::NoPreviewSource.english(),
            "no Preview source is selected"
        );
        assert_eq!(
            OverlayRefusal::AlreadyOff.english(),
            "this overlay channel is already off"
        );
        assert_eq!(
            OverlayRefusal::UpdateUnavailable.english(),
            "the channel is off or already shows the Preview source"
        );
        assert_eq!(
            OverlayRefusal::QueueEmpty(channel(4)).english(),
            "this overlay queue is empty"
        );
        assert_eq!(
            OverlayRefusal::UnknownInput(input(9)).english(),
            "the input no longer exists"
        );
        assert_eq!(
            OverlayRefusal::Session(Refusal::PermissionDenied(ControlPermission::Transition))
                .text(Locale::new(Language::Spanish)),
            "esta sesión no tiene el permiso transition"
        );
        assert_eq!(
            OverlayRefusal::from(Refusal::NotReady).message(),
            Refusal::NotReady.message()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one availability matrix across channel states
    fn channel_availability_follows_desired_confirmed_preview_and_gates() {
        let mut view = fixture_view();
        {
            let desired = desired_mut(&mut view, 3);
            desired.active = true;
            desired.source = Some(input(1));
            desired.queued_sources = vec![input(3)];
            desired.included_outputs = vec![output(1)];
        }
        let availability = AVAILABLE.channel_availability(Some(&view), channel(3));
        assert_eq!(
            availability,
            OverlayChannelAvailability {
                desired_active: true,
                confirmed_active: false,
                take: true,
                update: true,
                off: true,
                queue: true,
                next: true,
                transition: true,
                position: true,
                border: true,
                outputs: true,
            }
        );
        assert_eq!(
            overlay_channel_availability(AVAILABLE, Some(&view), channel(3)),
            availability
        );

        realized_mut(&mut view, 3).active = true;
        assert!(
            AVAILABLE
                .channel_availability(Some(&view), channel(3))
                .confirmed_active
        );

        // Update is unavailable while the channel already shows the Preview
        // source.
        desired_mut(&mut view, 3).source = Some(input(2));
        assert!(
            !AVAILABLE
                .channel_availability(Some(&view), channel(3))
                .update
        );

        let mut inactive = fixture_view();
        let idle = AVAILABLE.channel_availability(Some(&inactive), channel(4));
        assert_eq!(
            idle,
            OverlayChannelAvailability {
                desired_active: false,
                confirmed_active: false,
                take: true,
                update: false,
                off: false,
                queue: true,
                next: false,
                transition: true,
                position: true,
                border: true,
                outputs: true,
            }
        );
        inactive.outputs.clear();
        assert!(
            !AVAILABLE
                .channel_availability(Some(&inactive), channel(4))
                .outputs
        );

        let mut no_preview = fixture_view();
        no_preview.switcher.desired.preview = input(99);
        assert_eq!(preview_source(Some(&no_preview)), None);
        let unavailable_preview = AVAILABLE.channel_availability(Some(&no_preview), channel(4));
        assert!(!unavailable_preview.take);
        assert!(!unavailable_preview.update);
        assert!(!unavailable_preview.queue);
        assert!(unavailable_preview.transition);

        let mut missing = fixture_view();
        missing
            .desired_overlays
            .retain(|overlay| overlay.channel != 4);
        assert_eq!(
            AVAILABLE.channel_availability(Some(&missing), channel(4)),
            OverlayChannelAvailability::unavailable()
        );
        assert_eq!(
            AVAILABLE.channel_availability(None, channel(4)),
            OverlayChannelAvailability::unavailable()
        );

        let blocked = OverlayGate {
            can_transition: false,
            ..AVAILABLE
        };
        let blocked_availability = blocked.channel_availability(Some(&view), channel(3));
        assert!(blocked_availability.desired_active);
        assert!(blocked_availability.confirmed_active);
        assert!(!blocked_availability.take);
        assert!(!blocked_availability.update);
        assert!(!blocked_availability.off);
        assert!(!blocked_availability.queue);
        assert!(!blocked_availability.next);
        assert!(!blocked_availability.transition);
        assert!(!blocked_availability.position);
        assert!(!blocked_availability.border);
        assert!(!blocked_availability.outputs);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one resolution matrix across all overlay intents
    fn resolve_accepts_valid_intents_and_refuses_state_and_roster_errors() {
        let mut view = fixture_view();
        {
            let desired = desired_mut(&mut view, 3);
            desired.active = true;
            desired.source = Some(input(1));
            desired.queued_sources = vec![input(3)];
            desired.included_outputs = vec![output(1)];
        }
        let three = channel(3);
        let four = channel(4);

        let take = OverlayIntent::TakeOverlay {
            channel: three,
            source: input(3),
        };
        assert_eq!(AVAILABLE.resolve(Some(&view), take), Ok(take));
        let update = OverlayIntent::UpdateOverlay {
            channel: three,
            source: input(2),
        };
        assert_eq!(AVAILABLE.resolve(Some(&view), update), Ok(update));
        assert_eq!(
            AVAILABLE.resolve(
                Some(&view),
                OverlayIntent::UpdateOverlay {
                    channel: three,
                    source: input(1),
                }
            ),
            Err(OverlayRefusal::UpdateUnavailable)
        );
        assert_eq!(
            AVAILABLE.resolve(
                Some(&view),
                OverlayIntent::UpdateOverlay {
                    channel: four,
                    source: input(2),
                }
            ),
            Err(OverlayRefusal::UpdateUnavailable)
        );
        let off = OverlayIntent::OverlayOff { channel: three };
        assert_eq!(AVAILABLE.resolve(Some(&view), off), Ok(off));
        assert_eq!(
            AVAILABLE.resolve(Some(&view), OverlayIntent::OverlayOff { channel: four }),
            Err(OverlayRefusal::AlreadyOff)
        );

        let queued = OverlayIntent::QueueOverlay {
            channel: three,
            source: input(2),
        };
        assert_eq!(AVAILABLE.resolve(Some(&view), queued), Ok(queued));
        let next = OverlayIntent::TakeNextOverlay { channel: three };
        assert_eq!(AVAILABLE.resolve(Some(&view), next), Ok(next));
        assert_eq!(
            AVAILABLE.resolve(
                Some(&view),
                OverlayIntent::TakeNextOverlay { channel: four }
            ),
            Err(OverlayRefusal::QueueEmpty(four))
        );

        for duration_frames in [
            MIN_OVERLAY_TRANSITION_DURATION_FRAMES,
            MAX_OVERLAY_TRANSITION_DURATION_FRAMES,
        ] {
            let cycle = OverlayIntent::CycleOverlayTransition {
                channel: three,
                duration_frames,
            };
            assert_eq!(AVAILABLE.resolve(Some(&view), cycle), Ok(cycle));
            let set = OverlayIntent::SetOverlayTransition {
                channel: three,
                transition: OverlayTransitionKind::Fade,
                duration_frames,
            };
            assert_eq!(AVAILABLE.resolve(Some(&view), set), Ok(set));
        }
        for duration_frames in [0, MAX_OVERLAY_TRANSITION_DURATION_FRAMES + 1] {
            let expected = Err(OverlayRefusal::InvalidTransitionDuration {
                duration_frames,
                maximum: MAX_OVERLAY_TRANSITION_DURATION_FRAMES,
            });
            assert_eq!(
                AVAILABLE.resolve(
                    Some(&view),
                    OverlayIntent::CycleOverlayTransition {
                        channel: three,
                        duration_frames,
                    }
                ),
                expected
            );
            assert_eq!(
                AVAILABLE.resolve(
                    Some(&view),
                    OverlayIntent::SetOverlayTransition {
                        channel: three,
                        transition: OverlayTransitionKind::Merge,
                        duration_frames,
                    }
                ),
                expected
            );
        }
        for intent in [
            OverlayIntent::CycleOverlayPosition { channel: three },
            OverlayIntent::CycleOverlayBorder { channel: three },
        ] {
            assert_eq!(AVAILABLE.resolve(Some(&view), intent), Ok(intent));
        }

        // Output inclusion is allowed on an off channel; the output must
        // exist in the replicated roster.
        let toggle = OverlayIntent::ToggleOverlayOutput {
            channel: four,
            output: output(1),
        };
        assert_eq!(AVAILABLE.resolve(Some(&view), toggle), Ok(toggle));
        assert_eq!(
            AVAILABLE.resolve(
                Some(&view),
                OverlayIntent::ToggleOverlayOutput {
                    channel: three,
                    output: output(9),
                }
            ),
            Err(OverlayRefusal::UnknownOutput(output(9)))
        );

        for intent in [
            OverlayIntent::TakeOverlay {
                channel: three,
                source: input(9),
            },
            OverlayIntent::UpdateOverlay {
                channel: three,
                source: input(9),
            },
            OverlayIntent::QueueOverlay {
                channel: three,
                source: input(9),
            },
        ] {
            assert_eq!(
                AVAILABLE.resolve(Some(&view), intent),
                Err(OverlayRefusal::UnknownInput(input(9)))
            );
        }

        let mut missing = fixture_view();
        missing
            .desired_overlays
            .retain(|overlay| overlay.channel != 5);
        let five = channel(5);
        for intent in [
            OverlayIntent::TakeOverlay {
                channel: five,
                source: input(1),
            },
            OverlayIntent::UpdateOverlay {
                channel: five,
                source: input(2),
            },
            OverlayIntent::OverlayOff { channel: five },
            OverlayIntent::CycleOverlayTransition {
                channel: five,
                duration_frames: 30,
            },
            OverlayIntent::SetOverlayTransition {
                channel: five,
                transition: OverlayTransitionKind::Fade,
                duration_frames: 30,
            },
            OverlayIntent::CycleOverlayPosition { channel: five },
            OverlayIntent::CycleOverlayBorder { channel: five },
            OverlayIntent::QueueOverlay {
                channel: five,
                source: input(3),
            },
            OverlayIntent::TakeNextOverlay { channel: five },
            OverlayIntent::ToggleOverlayOutput {
                channel: five,
                output: output(1),
            },
        ] {
            assert_eq!(
                AVAILABLE.resolve(Some(&missing), intent),
                Err(OverlayRefusal::UnknownChannel(five))
            );
        }

        assert_eq!(
            AVAILABLE.resolve(None, OverlayIntent::OverlayOff { channel: three }),
            Err(OverlayRefusal::Session(Refusal::NotSynchronized))
        );
    }

    #[test]
    fn queue_depth_helpers_and_resolution_enforce_the_protocol_bound() {
        let mut view = fixture_view();
        let six = channel(6);
        desired_mut(&mut view, 6).queued_sources = (0..MAX_OVERLAY_QUEUE_DEPTH)
            .map(|index| input(index as u128 + 1))
            .collect();
        assert_eq!(queue_depth(Some(&view), six), Ok(MAX_OVERLAY_QUEUE_DEPTH));
        assert_eq!(
            queued_sources(Some(&view), six).unwrap().len(),
            MAX_OVERLAY_QUEUE_DEPTH
        );
        assert!(overlay_queue_depth_valid(MAX_OVERLAY_QUEUE_DEPTH));
        assert!(!overlay_queue_depth_valid(MAX_OVERLAY_QUEUE_DEPTH + 1));
        assert!(!overlay_queue_has_room(MAX_OVERLAY_QUEUE_DEPTH));
        assert!(overlay_queue_has_room(MAX_OVERLAY_QUEUE_DEPTH - 1));

        assert_eq!(
            AVAILABLE.resolve(
                Some(&view),
                OverlayIntent::QueueOverlay {
                    channel: six,
                    source: input(3),
                }
            ),
            Err(OverlayRefusal::QueueFull(six))
        );
        let availability = AVAILABLE.channel_availability(Some(&view), six);
        assert!(!availability.queue);
        assert!(availability.next);
        assert_eq!(
            AVAILABLE.resolve(Some(&view), OverlayIntent::TakeNextOverlay { channel: six }),
            Ok(OverlayIntent::TakeNextOverlay { channel: six })
        );

        desired_mut(&mut view, 6)
            .queued_sources
            .truncate(MAX_OVERLAY_QUEUE_DEPTH - 1);
        assert!(overlay_queue_has_room(MAX_OVERLAY_QUEUE_DEPTH - 1));
        assert!(AVAILABLE.channel_availability(Some(&view), six).queue);
        assert_eq!(
            AVAILABLE.resolve(
                Some(&view),
                OverlayIntent::QueueOverlay {
                    channel: six,
                    source: input(3),
                }
            ),
            Ok(OverlayIntent::QueueOverlay {
                channel: six,
                source: input(3),
            })
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one payload matrix across every overlay intent
    fn payload_mapping_uses_desired_overlay_state_and_exact_wire_ids() {
        let mut view = fixture_view();
        let four = channel(4);
        {
            let desired = desired_mut(&mut view, 4);
            desired.active = true;
            desired.source = Some(input(1));
            desired.transition = OverlayTransitionKind::Cut;
            desired.duration_frames = 30;
            desired.position = OverlayPositionPreset::FullFrame;
            desired.border = OverlayBorderPreset::None;
            desired.queued_sources = vec![input(3)];
            desired.included_outputs = vec![output(1)];
        }

        assert_eq!(
            OverlayIntent::TakeOverlay {
                channel: four,
                source: input(3),
            }
            .command_payload(Some(&view)),
            Ok(CommandPayload::TakeOverlay {
                channel: four,
                source: WireInputId::from_domain(input(3)),
            })
        );
        assert_eq!(
            OverlayIntent::UpdateOverlay {
                channel: four,
                source: input(2),
            }
            .command_payload(Some(&view)),
            Ok(CommandPayload::UpdateOverlay {
                channel: four,
                source: WireInputId::from_domain(input(2)),
            })
        );
        assert_eq!(
            OverlayIntent::OverlayOff { channel: four }.command_payload(Some(&view)),
            Ok(CommandPayload::OverlayOff { channel: four })
        );
        assert_eq!(
            OverlayIntent::CycleOverlayTransition {
                channel: four,
                duration_frames: 30,
            }
            .command_payload(Some(&view)),
            Ok(CommandPayload::ConfigureOverlayTransition {
                channel: four,
                transition: OverlayTransitionKind::Fade,
                duration_frames: 30,
            })
        );
        assert_eq!(
            OverlayIntent::SetOverlayTransition {
                channel: four,
                transition: OverlayTransitionKind::Merge,
                duration_frames: 12,
            }
            .command_payload(Some(&view)),
            Ok(CommandPayload::ConfigureOverlayTransition {
                channel: four,
                transition: OverlayTransitionKind::Merge,
                duration_frames: 12,
            })
        );
        assert_eq!(
            OverlayIntent::CycleOverlayPosition { channel: four }.command_payload(Some(&view)),
            Ok(CommandPayload::ConfigureOverlayAppearance {
                channel: four,
                position: OverlayPositionPreset::TopLeft,
                border: OverlayBorderPreset::None,
            })
        );
        assert_eq!(
            OverlayIntent::CycleOverlayBorder { channel: four }.command_payload(Some(&view)),
            Ok(CommandPayload::ConfigureOverlayAppearance {
                channel: four,
                position: OverlayPositionPreset::FullFrame,
                border: OverlayBorderPreset::ThinWhite,
            })
        );

        // The position and border cycles preserve the sibling preset.
        let other = desired_mut(&mut view, 4);
        other.position = OverlayPositionPreset::TopRight;
        other.border = OverlayBorderPreset::ThickWhite;
        assert_eq!(
            OverlayIntent::CycleOverlayPosition { channel: four }.command_payload(Some(&view)),
            Ok(CommandPayload::ConfigureOverlayAppearance {
                channel: four,
                position: OverlayPositionPreset::BottomLeft,
                border: OverlayBorderPreset::ThickWhite,
            })
        );
        assert_eq!(
            OverlayIntent::CycleOverlayBorder { channel: four }.command_payload(Some(&view)),
            Ok(CommandPayload::ConfigureOverlayAppearance {
                channel: four,
                position: OverlayPositionPreset::TopRight,
                border: OverlayBorderPreset::None,
            })
        );

        assert_eq!(
            OverlayIntent::QueueOverlay {
                channel: four,
                source: input(2),
            }
            .command_payload(Some(&view)),
            Ok(CommandPayload::QueueOverlay {
                channel: four,
                source: WireInputId::from_domain(input(2)),
            })
        );
        assert_eq!(
            OverlayIntent::TakeNextOverlay { channel: four }.command_payload(Some(&view)),
            Ok(CommandPayload::TakeNextOverlay { channel: four })
        );
        assert_eq!(
            OverlayIntent::ToggleOverlayOutput {
                channel: four,
                output: output(1),
            }
            .command_payload(Some(&view)),
            Ok(CommandPayload::SetOverlayOutputInclusion {
                channel: four,
                output: WireOutputId::from_domain(output(1)),
                included: false,
            })
        );
        assert_eq!(
            OverlayIntent::ToggleOverlayOutput {
                channel: four,
                output: output(2),
            }
            .command_payload(Some(&view)),
            Ok(CommandPayload::SetOverlayOutputInclusion {
                channel: four,
                output: WireOutputId::from_domain(output(2)),
                included: true,
            })
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one rejection matrix across all overlay intents
    fn payload_mapping_rejects_unknown_channel_source_output_and_bad_duration() {
        let view = fixture_view();
        let four = channel(4);

        assert_eq!(
            OverlayIntent::OverlayOff { channel: four }.command_payload(None),
            Err(OverlayRefusal::Session(Refusal::NotSynchronized))
        );
        for intent in [
            OverlayIntent::TakeOverlay {
                channel: four,
                source: input(9),
            },
            OverlayIntent::UpdateOverlay {
                channel: four,
                source: input(9),
            },
            OverlayIntent::QueueOverlay {
                channel: four,
                source: input(9),
            },
        ] {
            assert_eq!(
                intent.command_payload(Some(&view)),
                Err(OverlayRefusal::UnknownInput(input(9)))
            );
        }
        assert_eq!(
            OverlayIntent::ToggleOverlayOutput {
                channel: four,
                output: output(9),
            }
            .command_payload(Some(&view)),
            Err(OverlayRefusal::UnknownOutput(output(9)))
        );
        for duration_frames in [0, MAX_OVERLAY_TRANSITION_DURATION_FRAMES + 1] {
            let expected = Err(OverlayRefusal::InvalidTransitionDuration {
                duration_frames,
                maximum: MAX_OVERLAY_TRANSITION_DURATION_FRAMES,
            });
            assert_eq!(
                OverlayIntent::CycleOverlayTransition {
                    channel: four,
                    duration_frames,
                }
                .command_payload(Some(&view)),
                expected
            );
            assert_eq!(
                OverlayIntent::SetOverlayTransition {
                    channel: four,
                    transition: OverlayTransitionKind::Cut,
                    duration_frames,
                }
                .command_payload(Some(&view)),
                expected
            );
        }

        let mut missing = fixture_view();
        missing
            .desired_overlays
            .retain(|overlay| overlay.channel != four.number());
        missing
            .realized_overlays
            .retain(|overlay| overlay.channel != four.number());
        for intent in [
            OverlayIntent::TakeOverlay {
                channel: four,
                source: input(1),
            },
            OverlayIntent::CycleOverlayPosition { channel: four },
            OverlayIntent::TakeNextOverlay { channel: four },
            OverlayIntent::ToggleOverlayOutput {
                channel: four,
                output: output(1),
            },
        ] {
            assert_eq!(
                intent.command_payload(Some(&missing)),
                Err(OverlayRefusal::UnknownChannel(four))
            );
        }

        assert_eq!(
            desired_overlay(None, four),
            Err(OverlayRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            desired_overlay(Some(&missing), four),
            Err(OverlayRefusal::UnknownChannel(four))
        );
        assert_eq!(
            realized_overlay(None, four),
            Err(OverlayRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(realized_overlay(Some(&missing), four), Ok(None));
        assert_eq!(
            desired_overlay_output_included(None, four, output(1)),
            Err(OverlayRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            desired_overlay_output_included(Some(&view), four, output(1)),
            Ok(false)
        );
        assert_eq!(
            desired_overlay_output_included(Some(&view), four, output(9)),
            Err(OverlayRefusal::UnknownOutput(output(9)))
        );
        assert_eq!(
            queued_sources(None, four),
            Err(OverlayRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            queue_depth(Some(&missing), four),
            Err(OverlayRefusal::UnknownChannel(four))
        );
    }

    #[test]
    fn preset_cycles_follow_operator_order_and_wrap() {
        let mut transition = OverlayTransitionKind::Cut;
        let mut seen = Vec::new();
        for _ in 0..OverlayTransitionKind::ALL.len() {
            seen.push(transition);
            transition = next_overlay_transition(transition);
        }
        assert_eq!(seen, OverlayTransitionKind::ALL.to_vec());
        assert_eq!(transition, OverlayTransitionKind::Cut);

        let mut position = OverlayPositionPreset::FullFrame;
        let mut positions = Vec::new();
        for _ in 0..5 {
            positions.push(position);
            position = next_overlay_position(position);
        }
        assert_eq!(
            positions,
            vec![
                OverlayPositionPreset::FullFrame,
                OverlayPositionPreset::TopLeft,
                OverlayPositionPreset::TopRight,
                OverlayPositionPreset::BottomLeft,
                OverlayPositionPreset::BottomRight,
            ]
        );
        assert_eq!(position, OverlayPositionPreset::FullFrame);

        let mut border = OverlayBorderPreset::None;
        let mut borders = Vec::new();
        for _ in 0..3 {
            borders.push(border);
            border = next_overlay_border(border);
        }
        assert_eq!(
            borders,
            vec![
                OverlayBorderPreset::None,
                OverlayBorderPreset::ThinWhite,
                OverlayBorderPreset::ThickWhite,
            ]
        );
        assert_eq!(border, OverlayBorderPreset::None);
    }

    #[test]
    fn toggle_intent_uses_active_state_and_preview_source() {
        let view = fixture_view();
        let four = channel(4);
        assert_eq!(
            toggle_intent(AVAILABLE, Some(&view), four),
            Ok(OverlayIntent::TakeOverlay {
                channel: four,
                source: input(2),
            })
        );
        assert_eq!(
            AVAILABLE.toggle_intent(Some(&view), four),
            Ok(OverlayIntent::TakeOverlay {
                channel: four,
                source: input(2),
            })
        );

        let mut active = fixture_view();
        {
            let desired = desired_mut(&mut active, 4);
            desired.active = true;
            desired.source = Some(input(1));
        }
        assert_eq!(
            toggle_intent(AVAILABLE, Some(&active), four),
            Ok(OverlayIntent::OverlayOff { channel: four })
        );

        let mut no_preview = fixture_view();
        no_preview.switcher.desired.preview = input(99);
        assert_eq!(
            toggle_intent(AVAILABLE, Some(&no_preview), four),
            Err(OverlayRefusal::NoPreviewSource)
        );
        // Turning an active channel off never needs a Preview source.
        no_preview.desired_overlays[3].active = true;
        no_preview.desired_overlays[3].source = Some(input(1));
        assert_eq!(
            toggle_intent(AVAILABLE, Some(&no_preview), four),
            Ok(OverlayIntent::OverlayOff { channel: four })
        );

        let mut missing = fixture_view();
        missing
            .desired_overlays
            .retain(|overlay| overlay.channel != four.number());
        assert_eq!(
            toggle_intent(AVAILABLE, Some(&missing), four),
            Err(OverlayRefusal::UnknownChannel(four))
        );
        assert_eq!(
            toggle_intent(AVAILABLE, None, four),
            Err(OverlayRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            toggle_intent(gate(StudioConnectionStatus::Connecting), Some(&view), four),
            Err(OverlayRefusal::Session(Refusal::NotReady))
        );
    }

    #[test]
    fn every_overlay_intent_is_ordered_and_uses_the_transition_permission() {
        let four = channel(4);
        let intents = [
            OverlayIntent::TakeOverlay {
                channel: four,
                source: input(2),
            },
            OverlayIntent::UpdateOverlay {
                channel: four,
                source: input(2),
            },
            OverlayIntent::OverlayOff { channel: four },
            OverlayIntent::CycleOverlayTransition {
                channel: four,
                duration_frames: 30,
            },
            OverlayIntent::SetOverlayTransition {
                channel: four,
                transition: OverlayTransitionKind::Fade,
                duration_frames: 30,
            },
            OverlayIntent::CycleOverlayPosition { channel: four },
            OverlayIntent::CycleOverlayBorder { channel: four },
            OverlayIntent::QueueOverlay {
                channel: four,
                source: input(3),
            },
            OverlayIntent::TakeNextOverlay { channel: four },
            OverlayIntent::ToggleOverlayOutput {
                channel: four,
                output: output(1),
            },
        ];
        for intent in intents {
            assert_eq!(intent.channel(), four);
            assert_eq!(intent.permission(), ControlPermission::Transition);
            assert!(intent.is_ordered());
        }

        let mut tail = OverlayIntent::CycleOverlayPosition { channel: four };
        let incoming = OverlayIntent::CycleOverlayPosition { channel: four };
        assert!(!coalesce_adjacent(&mut tail, &incoming));
        assert_eq!(tail, incoming);
        let mut tail = OverlayIntent::ToggleOverlayOutput {
            channel: four,
            output: output(1),
        };
        let incoming = OverlayIntent::ToggleOverlayOutput {
            channel: four,
            output: output(1),
        };
        assert!(!coalesce_adjacent(&mut tail, &incoming));
        assert_eq!(tail, incoming);
    }

    #[test]
    fn ordered_pending_queue_preserves_overlay_commands_and_reports_saturation() {
        let four = channel(4);
        let intents = vec![
            OverlayIntent::TakeOverlay {
                channel: four,
                source: input(2),
            },
            OverlayIntent::CycleOverlayPosition { channel: four },
            OverlayIntent::CycleOverlayPosition { channel: four },
            OverlayIntent::CycleOverlayBorder { channel: four },
            OverlayIntent::ToggleOverlayOutput {
                channel: four,
                output: output(1),
            },
            OverlayIntent::ToggleOverlayOutput {
                channel: four,
                output: output(1),
            },
            OverlayIntent::QueueOverlay {
                channel: four,
                source: input(3),
            },
            OverlayIntent::TakeNextOverlay { channel: four },
            OverlayIntent::OverlayOff { channel: four },
        ];
        let mut queue = PendingQueue::new(intents.len());
        for intent in intents.clone() {
            assert_eq!(queue.push_with(intent, coalesce_adjacent), Ok(()));
        }
        assert_eq!(queue.len(), intents.len());
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), intents);

        let first = OverlayIntent::CycleOverlayPosition { channel: four };
        let second = OverlayIntent::TakeNextOverlay { channel: four };
        let third = OverlayIntent::OverlayOff { channel: four };
        let mut bounded = PendingQueue::new(2);
        assert_eq!(bounded.push(first), Ok(()));
        assert_eq!(bounded.push(second), Ok(()));
        assert_eq!(bounded.push(third), Err(QueueFull));
        assert_eq!(bounded.iter().copied().collect::<Vec<_>>(), [first, second]);
        assert_eq!(bounded.pop_front(), Some(first));
        assert_eq!(bounded.push(third), Ok(()));
        assert_eq!(bounded.iter().copied().collect::<Vec<_>>(), [second, third]);
    }

    #[test]
    fn overlay_diag_line_separates_desired_from_confirmation() {
        let desired = OverlayStatus {
            channel: 1,
            source: Some(input(2)),
            active: true,
            opacity: u8::MAX,
            transition: OverlayTransitionKind::Cut,
            duration_frames: 30,
            position: OverlayPositionPreset::TopLeft,
            border: OverlayBorderPreset::ThinWhite,
            queued_sources: vec![input(3)],
            included_outputs: Vec::new(),
        };
        let confirmed = OverlayStatus {
            channel: 1,
            source: None,
            active: false,
            opacity: 0,
            transition: OverlayTransitionKind::Cut,
            duration_frames: 30,
            position: OverlayPositionPreset::FullFrame,
            border: OverlayBorderPreset::None,
            queued_sources: Vec::new(),
            included_outputs: Vec::new(),
        };
        let name = |input: InputId| format!("Cam {input}");
        assert_eq!(
            overlay_diag_line(Locale::ENGLISH, 1, Some(&desired), Some(&confirmed), name),
            "O1 · desired: Cam 2, active, opacity 255, queue 1, tl, thin · \
             confirmed: none, inactive, opacity 0, queue 0, full, no border"
        );
        assert!(
            overlay_diag_line(Locale::ENGLISH, 1, None, Some(&confirmed), name)
                .contains("desired: unavailable")
        );
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            overlay_diag_line(spanish, 1, Some(&desired), None, name),
            "O1 · pedido: Cam 2, activo, opacidad 255, cola 1, si, fino · confirmado: no disponible"
        );
    }
}
