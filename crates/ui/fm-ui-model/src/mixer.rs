//! Pure audio-mixer workflow state.
//!
//! This module owns the toolkit-free mixer strip updates, intent and operation
//! types, session gates, typed refusals, protocol payload mapping and
//! adjacent-coalescing policy shared by the current egui shell and the
//! upcoming Rune shell. It never reads a clock, draws a widget or dispatches a
//! command: callers reduce one model view, resolve an accepted [`MixerIntent`]
//! into its protocol payload, and keep one bounded FIFO whose adjacent
//! replaceable values use [`coalesce_adjacent`].
//!
//! Live level drags are replaceable: an adjacent strip-level update merges its
//! changed fields, and group, monitor and aux-bus levels keep only the latest
//! value of their target. A strip DSP drag is latest-wins per target and
//! gesture token, reusing [`crate::strip_dsp`] for the draft and send throttle.
//! Labels, group assignments, renames and every other mixer operation stay
//! ordered. Meter ballistics remain in [`crate::meter_ballistics`].

use std::collections::BTreeSet;

use fm_protocol::{AudioDspTarget, AudioMixerOperation, CommandPayload, GradeGesture, WireInputId};
use fm_types::InputId;
use fm_types::audio_bus::{AudioSends, AuxBusNumber};
use fm_types::strip_dsp::{StripDsp, StripDspTarget};

use crate::strip_dsp::set_operation;
use crate::switching::{
    ControlGate, ControlPermission, Refusal, SessionPermissions, StudioConnectionStatus,
};
use crate::{ClientView, InputAudioStripStatus};

/// Lowest accepted mixer gain, in milli-dB (-96 dB).
pub const MIN_GAIN_MILLIDB: i32 = -96_000;
/// Highest accepted mixer gain, in milli-dB (+24 dB).
pub const MAX_GAIN_MILLIDB: i32 = 24_000;
/// Lowest accepted balance or pan position, in basis points.
pub const MIN_BALANCE_BASIS_POINTS: i32 = -10_000;
/// Highest accepted balance or pan position, in basis points.
pub const MAX_BALANCE_BASIS_POINTS: i32 = 10_000;
/// Largest accepted strip delay, in samples.
pub const MAX_STRIP_DELAY_SAMPLES: u32 = 48_000;

/// Whether `target` names a DSP chain of `view`: Master and aux buses always
/// have chains once synchronized, and an input only while it is in the show.
#[must_use]
pub fn strip_dsp_target_known(view: &ClientView, target: StripDspTarget) -> bool {
    match target {
        StripDspTarget::Master | StripDspTarget::Aux(_) => true,
        StripDspTarget::Input(input) => view.inputs.contains(&input),
    }
}

/// Changed controls for one input's Master audio strip.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct InputAudioStripUpdate {
    pub gain_millidb: Option<i32>,
    pub balance_basis_points: Option<i32>,
    /// Mono source position (AU-001).
    pub pan_basis_points: Option<i32>,
    pub muted: Option<bool>,
    pub soloed: Option<bool>,
    pub follow_video: Option<bool>,
    pub delay_samples: Option<u32>,
    /// Master and each aux bus the strip feeds, with its level and tap
    /// (AU-002, Protocol 2.130).
    pub sends: Option<AudioSends>,
}

impl InputAudioStripUpdate {
    /// Whether no field changed.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.gain_millidb.is_none()
            && self.balance_basis_points.is_none()
            && self.pan_basis_points.is_none()
            && self.muted.is_none()
            && self.soloed.is_none()
            && self.follow_video.is_none()
            && self.delay_samples.is_none()
            && self.sends.is_none()
    }

    /// Merges `incoming`'s changed fields over this update's, incoming wins.
    /// A field left `None` keeps the earlier value.
    pub fn merge(&mut self, incoming: Self) {
        self.gain_millidb = incoming.gain_millidb.or(self.gain_millidb);
        self.balance_basis_points = incoming.balance_basis_points.or(self.balance_basis_points);
        self.pan_basis_points = incoming.pan_basis_points.or(self.pan_basis_points);
        self.muted = incoming.muted.or(self.muted);
        self.soloed = incoming.soloed.or(self.soloed);
        self.follow_video = incoming.follow_video.or(self.follow_video);
        self.delay_samples = incoming.delay_samples.or(self.delay_samples);
        self.sends = incoming.sends.or(self.sends);
    }

    /// Completes this partial update from the confirmed `strip`: fields left
    /// `None` keep the strip's current value.
    #[must_use]
    pub fn command_payload(&self, input: InputId, strip: &InputAudioStripStatus) -> CommandPayload {
        CommandPayload::SetInputAudioStrip {
            input: WireInputId::from_domain(input),
            gain_millidb: self.gain_millidb.unwrap_or(strip.gain_millidb),
            balance_basis_points: self
                .balance_basis_points
                .unwrap_or(strip.balance_basis_points),
            pan_basis_points: self.pan_basis_points.unwrap_or(strip.pan_basis_points),
            muted: self.muted.unwrap_or(strip.muted),
            soloed: self.soloed.unwrap_or(strip.soloed),
            follow_video: self.follow_video.unwrap_or(strip.follow_video),
            delay_samples: self.delay_samples.unwrap_or(strip.delay_samples),
            sends: self.sends.unwrap_or(strip.sends),
        }
    }
}

/// Session and replicated-state gates for mixer controls.
///
/// All mixer commands are authorized by `control_audio` on the authority;
/// Studio's bus window also gates its project-edit surface (aux-bus names,
/// devices, OMT, DSP presets and output routing) on `edit_project`, and asks
/// for the headphone output-device list only when both grants are present.
/// The mixer gate keeps both grant bits separate so each surface is gated as
/// it is today.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MixerGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub can_control_audio: bool,
    pub can_edit_project: bool,
}

impl MixerGate {
    /// Builds the gate from the shared switching control gate.
    #[must_use]
    pub const fn from_control(gate: ControlGate) -> Self {
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            can_control_audio: gate.permissions.control_audio,
            can_edit_project: gate.permissions.edit_project,
        }
    }

    /// The shared switching gate this adapter represents; transition gates
    /// never block mixer controls.
    #[must_use]
    pub const fn control_gate(self) -> ControlGate {
        ControlGate {
            connection: self.connection_status,
            has_view: self.has_view,
            permissions: SessionPermissions {
                select_preview: false,
                transition: false,
                control_audio: self.can_control_audio,
                edit_project: self.can_edit_project,
            },
            manual_transition_in_flight: false,
            transition_in_flight: false,
        }
    }

    /// The first gate that blocks a control needing `permission`, in the
    /// order an operator would fix them: connection, synchronized state, then
    /// the session grant. Mixer controls only use `control_audio` and
    /// `edit_project`; the other permissions are treated as denied.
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
            ControlPermission::ControlAudio => self.can_control_audio,
            ControlPermission::EditProject => self.can_edit_project,
            ControlPermission::SelectPreview | ControlPermission::Transition => false,
        };
        if !allowed {
            return Some(Refusal::PermissionDenied(permission));
        }
        None
    }

    /// The first gate that refuses live audio controls.
    #[must_use]
    pub const fn audio_refusal(self) -> Option<Refusal> {
        self.permission_refusal(ControlPermission::ControlAudio)
    }

    /// The first gate that refuses project-edit mixer controls.
    #[must_use]
    pub const fn edit_refusal(self) -> Option<Refusal> {
        self.permission_refusal(ControlPermission::EditProject)
    }

    /// The first gate that refuses `intent`'s permission.
    #[must_use]
    pub fn intent_refusal(self, intent: &MixerIntent) -> Option<Refusal> {
        self.permission_refusal(intent.permission())
    }

    /// Computes mixer availability from the session gates.
    #[must_use]
    pub fn availability(self) -> MixerAvailability {
        let audio = self.audio_refusal().is_none();
        let project_edit = self.edit_refusal().is_none();
        MixerAvailability {
            audio,
            project_edit,
            output_devices: audio && project_edit,
        }
    }

    /// Resolves one mixer intent against the session gates and the replicated
    /// view, returning the exact intent to send or the first refusal.
    ///
    /// # Errors
    ///
    /// Returns the session, synchronization or permission refusal that blocks
    /// the intent, or a stale-input, out-of-range or otherwise disallowed
    /// mixer value refusal.
    pub fn resolve(
        self,
        view: Option<&ClientView>,
        intent: MixerIntent,
    ) -> Result<MixerIntent, Refusal> {
        if let Some(refusal) = self.intent_refusal(&intent) {
            return Err(refusal);
        }
        let view = view.ok_or(Refusal::NotSynchronized)?;
        validate_mixer_intent(view, &intent)?;
        Ok(intent)
    }
}

/// The mixer controls currently available.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MixerAvailability {
    /// Live mixer controls (strip faders, mutes, solos, sends, labels and
    /// groups, group levels/parents/solos, monitor and aux-bus levels, solo
    /// mode, monitor device entry and strip DSP): ready, synchronized and
    /// `control_audio`.
    pub audio: bool,
    /// Project-edit mixer controls (aux-bus name, device, OMT and DSP
    /// preset; output bus and mix-minus routing): ready, synchronized and
    /// `edit_project`.
    pub project_edit: bool,
    /// The headphone output-device list (Protocol 2.102): `audio` and
    /// `project_edit`, matching Studio's current output-list gate.
    pub output_devices: bool,
}

/// Computes mixer availability without drawing or dispatching intents.
#[must_use]
pub const fn mixer_availability(gate: MixerGate) -> MixerAvailability {
    let audio = gate.audio_refusal().is_none();
    let project_edit = gate.edit_refusal().is_none();
    MixerAvailability {
        audio,
        project_edit,
        output_devices: audio && project_edit,
    }
}

/// A toolkit-free audio-mixer operator intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MixerIntent {
    /// Updates changed Master-strip controls on one input.
    SetInputAudioStrip {
        input: InputId,
        update: InputAudioStripUpdate,
    },
    /// Labels one input's mixer strip; empty shows the input name.
    SetAudioStripLabel { input: InputId, label: String },
    /// Assigns one input's strip to a group (`1..=4`) or to none.
    SetAudioStripGroup { input: InputId, group: Option<u8> },
    /// Renames one strip group.
    RenameAudioGroup { group: u8, name: String },
    /// Moves one strip group's fader or mute.
    SetAudioGroupLevel {
        group: u8,
        gain_millidb: i32,
        muted: bool,
    },
    /// Moves the monitor feed's level or mute; Program is untouched (2.53).
    SetMonitorLevel { gain_millidb: i32, muted: bool },
    /// Moves one aux bus's fader or mute (2.118).
    SetAuxBusLevel {
        bus: AuxBusNumber,
        gain_millidb: i32,
        muted: bool,
    },
    /// Replaces a strip's, Master's or aux bus's DSP chain (AU-005); a drag
    /// carries one gesture token so the authority folds it into one undo step.
    SetStripDsp {
        target: StripDspTarget,
        chain: StripDsp,
        gesture: Option<GradeGesture>,
    },
    /// Any other mixer operation, already in wire form (group solo, group
    /// parent, solo mode, monitor device, aux-bus metadata/DSP/device/OMT,
    /// output routing, loudness reset and plugin chains).
    AudioMixer(AudioMixerOperation),
}

impl MixerIntent {
    /// The session permission this intent needs, mirroring Studio's current
    /// mixer gates: live controls use `control_audio`, and the bus window's
    /// project-edit operations use `edit_project`.
    #[must_use]
    pub fn permission(&self) -> ControlPermission {
        match self {
            Self::SetInputAudioStrip { .. }
            | Self::SetAudioStripLabel { .. }
            | Self::SetAudioStripGroup { .. }
            | Self::RenameAudioGroup { .. }
            | Self::SetAudioGroupLevel { .. }
            | Self::SetMonitorLevel { .. }
            | Self::SetAuxBusLevel { .. }
            | Self::SetStripDsp { .. } => ControlPermission::ControlAudio,
            Self::AudioMixer(operation) => mixer_operation_permission(operation),
        }
    }

    /// The protocol payload for this accepted intent.
    ///
    /// A strip update is completed from the strip in `view`; every other
    /// intent maps without consulting replicated state.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::NotSynchronized`] when a strip update has no view,
    /// or [`Refusal::UnknownInput`] when the view no longer has that input's
    /// audio strip.
    pub fn command_payload(self, view: Option<&ClientView>) -> Result<CommandPayload, Refusal> {
        Ok(match self {
            Self::SetInputAudioStrip { input, update } => {
                let view = view.ok_or(Refusal::NotSynchronized)?;
                let strip = view
                    .input_audio_strips
                    .iter()
                    .find(|strip| strip.input == input)
                    .ok_or(Refusal::UnknownInput(input))?;
                update.command_payload(input, strip)
            }
            Self::SetAudioStripLabel { input, label } => {
                CommandPayload::AudioMixer(AudioMixerOperation::SetLabel {
                    input: WireInputId::from_domain(input),
                    label,
                })
            }
            Self::SetAudioStripGroup { input, group } => {
                CommandPayload::AudioMixer(AudioMixerOperation::SetGroup {
                    input: WireInputId::from_domain(input),
                    group,
                })
            }
            Self::RenameAudioGroup { group, name } => {
                CommandPayload::AudioMixer(AudioMixerOperation::RenameGroup { group, name })
            }
            Self::SetAudioGroupLevel {
                group,
                gain_millidb,
                muted,
            } => CommandPayload::AudioMixer(AudioMixerOperation::SetGroupLevel {
                group,
                gain_millidb,
                muted,
            }),
            Self::SetMonitorLevel {
                gain_millidb,
                muted,
            } => CommandPayload::AudioMixer(AudioMixerOperation::SetMonitorLevel {
                gain_millidb,
                muted,
            }),
            Self::SetAuxBusLevel {
                bus,
                gain_millidb,
                muted,
            } => CommandPayload::AudioMixer(AudioMixerOperation::SetAuxBusLevel {
                bus,
                gain_millidb,
                muted,
            }),
            Self::SetStripDsp {
                target,
                chain,
                gesture,
            } => CommandPayload::AudioMixer(set_operation(target, chain, gesture)),
            Self::AudioMixer(operation) => CommandPayload::AudioMixer(operation),
        })
    }
}

impl From<AudioMixerOperation> for MixerIntent {
    fn from(operation: AudioMixerOperation) -> Self {
        match operation {
            AudioMixerOperation::SetLabel { input, label } => Self::SetAudioStripLabel {
                input: input.to_domain(),
                label,
            },
            AudioMixerOperation::SetGroup { input, group } => Self::SetAudioStripGroup {
                input: input.to_domain(),
                group,
            },
            AudioMixerOperation::RenameGroup { group, name } => {
                Self::RenameAudioGroup { group, name }
            }
            AudioMixerOperation::SetGroupLevel {
                group,
                gain_millidb,
                muted,
            } => Self::SetAudioGroupLevel {
                group,
                gain_millidb,
                muted,
            },
            AudioMixerOperation::SetMonitorLevel {
                gain_millidb,
                muted,
            } => Self::SetMonitorLevel {
                gain_millidb,
                muted,
            },
            AudioMixerOperation::SetAuxBusLevel {
                bus,
                gain_millidb,
                muted,
            } => Self::SetAuxBusLevel {
                bus,
                gain_millidb,
                muted,
            },
            AudioMixerOperation::SetStripDsp {
                target,
                chain,
                gesture,
            } => Self::SetStripDsp {
                target: domain_dsp_target(target),
                chain: *chain,
                gesture,
            },
            other => Self::AudioMixer(other),
        }
    }
}

fn mixer_operation_permission(operation: &AudioMixerOperation) -> ControlPermission {
    match operation {
        AudioMixerOperation::RenameAuxBus { .. }
        | AudioMixerOperation::SetAuxBusDsp { .. }
        | AudioMixerOperation::SetAuxBusDevice { .. }
        | AudioMixerOperation::SetAuxBusOmt { .. }
        | AudioMixerOperation::SetOutputBus { .. }
        | AudioMixerOperation::SetOutputMixMinus { .. } => ControlPermission::EditProject,
        _ => ControlPermission::ControlAudio,
    }
}

fn domain_dsp_target(target: AudioDspTarget) -> StripDspTarget {
    match target {
        AudioDspTarget::Master => StripDspTarget::Master,
        AudioDspTarget::Input(input) => StripDspTarget::Input(input.to_domain()),
        AudioDspTarget::Aux(bus) => StripDspTarget::Aux(bus),
    }
}

/// Coalesces an adjacent mixer intent when it is a replaceable value.
///
/// Only replaceable values replace a queued tail, and only when adjacent:
///
/// * two updates of the same input's strip merge their changed fields
///   (incoming wins, `None` keeps the earlier value);
/// * a group fader/mute pair and an aux bus level/mute pair merge only for the
///   same group or bus;
/// * any two monitor level/mute pairs merge;
/// * two strip DSP sets merge only for the same target and gesture token,
///   keeping the queued set's gesture (so the drag's first set still opens
///   its undo step) and replacing only the chain.
///
/// Labels, group assignments, renames, other operations and every pair across
/// a different intent boundary stay ordered and are never merged.
#[must_use]
pub fn coalesce_adjacent(tail: &mut MixerIntent, incoming: &MixerIntent) -> bool {
    match (tail, incoming) {
        (
            MixerIntent::SetInputAudioStrip {
                input: current_input,
                update: current_update,
            },
            MixerIntent::SetInputAudioStrip { input, update },
        ) if *current_input == *input => {
            current_update.merge(*update);
            true
        }
        (
            MixerIntent::SetAudioGroupLevel {
                group: current_group,
                gain_millidb: current_gain,
                muted: current_muted,
            },
            MixerIntent::SetAudioGroupLevel {
                group,
                gain_millidb,
                muted,
            },
        ) if *current_group == *group => {
            *current_gain = *gain_millidb;
            *current_muted = *muted;
            true
        }
        (
            MixerIntent::SetMonitorLevel {
                gain_millidb: current_gain,
                muted: current_muted,
            },
            MixerIntent::SetMonitorLevel {
                gain_millidb,
                muted,
            },
        ) => {
            *current_gain = *gain_millidb;
            *current_muted = *muted;
            true
        }
        (
            MixerIntent::SetAuxBusLevel {
                bus: current_bus,
                gain_millidb: current_gain,
                muted: current_muted,
            },
            MixerIntent::SetAuxBusLevel {
                bus,
                gain_millidb,
                muted,
            },
        ) if *current_bus == *bus => {
            *current_gain = *gain_millidb;
            *current_muted = *muted;
            true
        }
        (
            MixerIntent::SetStripDsp {
                target: current_target,
                chain: current_chain,
                gesture: current_gesture,
            },
            MixerIntent::SetStripDsp {
                target,
                chain,
                gesture,
            },
        ) if *current_target == *target
            && current_gesture.map(|gesture| gesture.token)
                == gesture.map(|gesture| gesture.token) =>
        {
            *current_chain = *chain;
            true
        }
        // Equivalent raw operations follow the same replaceable-value policy
        // as their typed intents, preserving the worker's existing coalescing.
        (MixerIntent::AudioMixer(current), MixerIntent::AudioMixer(incoming)) => {
            coalesce_adjacent_operation(current, incoming)
        }
        _ => false,
    }
}

fn coalesce_adjacent_operation(
    current: &mut AudioMixerOperation,
    incoming: &AudioMixerOperation,
) -> bool {
    match (current, incoming) {
        (
            AudioMixerOperation::SetMonitorLevel {
                gain_millidb: current_gain,
                muted: current_muted,
            },
            AudioMixerOperation::SetMonitorLevel {
                gain_millidb,
                muted,
            },
        ) => {
            *current_gain = *gain_millidb;
            *current_muted = *muted;
            true
        }
        (
            AudioMixerOperation::SetAuxBusLevel {
                bus: current_bus,
                gain_millidb: current_gain,
                muted: current_muted,
            },
            AudioMixerOperation::SetAuxBusLevel {
                bus,
                gain_millidb,
                muted,
            },
        ) if *current_bus == *bus => {
            *current_gain = *gain_millidb;
            *current_muted = *muted;
            true
        }
        (
            AudioMixerOperation::SetStripDsp {
                target: current_target,
                chain: current_chain,
                gesture: current_gesture,
            },
            AudioMixerOperation::SetStripDsp {
                target,
                chain,
                gesture,
            },
        ) if *current_target == *target
            && current_gesture.map(|gesture| gesture.token)
                == gesture.map(|gesture| gesture.token) =>
        {
            **current_chain = **chain;
            true
        }
        _ => false,
    }
}

fn validate_mixer_intent(view: &ClientView, intent: &MixerIntent) -> Result<(), Refusal> {
    match intent {
        MixerIntent::SetInputAudioStrip { input, update } => {
            if !view
                .input_audio_strips
                .iter()
                .any(|strip| strip.input == *input)
            {
                return Err(Refusal::UnknownInput(*input));
            }
            validate_update(*update)
        }
        MixerIntent::SetAudioStripLabel { input, label } => {
            if !view.inputs.contains(input) {
                return Err(Refusal::UnknownInput(*input));
            }
            if !fm_protocol::audio_label_is_valid(label, true) {
                return Err(Refusal::StateDisallows);
            }
            Ok(())
        }
        MixerIntent::SetAudioStripGroup { input, group } => {
            if !view.inputs.contains(input) {
                return Err(Refusal::UnknownInput(*input));
            }
            if !group.is_none_or(fm_protocol::audio_group_is_valid) {
                return Err(Refusal::StateDisallows);
            }
            Ok(())
        }
        MixerIntent::RenameAudioGroup { group, name } => {
            if !fm_protocol::audio_group_is_valid(*group)
                || !fm_protocol::audio_label_is_valid(name, false)
            {
                return Err(Refusal::StateDisallows);
            }
            Ok(())
        }
        MixerIntent::SetAudioGroupLevel {
            group,
            gain_millidb,
            ..
        } => {
            if !fm_protocol::audio_group_is_valid(*group) || !gain_is_valid(*gain_millidb) {
                return Err(Refusal::StateDisallows);
            }
            Ok(())
        }
        MixerIntent::SetMonitorLevel { gain_millidb, .. }
        | MixerIntent::SetAuxBusLevel { gain_millidb, .. } => {
            if !gain_is_valid(*gain_millidb) {
                return Err(Refusal::StateDisallows);
            }
            Ok(())
        }
        MixerIntent::SetStripDsp { target, chain, .. } => {
            if chain.validate().is_err() {
                return Err(Refusal::StateDisallows);
            }
            match target {
                StripDspTarget::Input(input) if !strip_dsp_target_known(view, *target) => {
                    Err(Refusal::UnknownInput(*input))
                }
                StripDspTarget::Master | StripDspTarget::Aux(_) | StripDspTarget::Input(_) => {
                    Ok(())
                }
            }
        }
        MixerIntent::AudioMixer(operation) => validate_mixer_operation(view, operation),
    }
}

fn validate_update(update: InputAudioStripUpdate) -> Result<(), Refusal> {
    if update.gain_millidb.is_some_and(|gain| !gain_is_valid(gain))
        || update
            .balance_basis_points
            .is_some_and(|balance| !balance_is_valid(balance))
        || update
            .pan_basis_points
            .is_some_and(|pan| !balance_is_valid(pan))
        || update
            .delay_samples
            .is_some_and(|delay| delay > MAX_STRIP_DELAY_SAMPLES)
        || update.sends.is_some_and(|sends| sends.validate().is_err())
    {
        return Err(Refusal::StateDisallows);
    }
    Ok(())
}

fn validate_mixer_operation(
    view: &ClientView,
    operation: &AudioMixerOperation,
) -> Result<(), Refusal> {
    let known = |input: &WireInputId| view.inputs.contains(&input.to_domain());
    let valid = match operation {
        AudioMixerOperation::SetLabel { input, label } => {
            known(input) && fm_protocol::audio_label_is_valid(label, true)
        }
        AudioMixerOperation::SetGroup { input, group } => {
            known(input) && group.is_none_or(fm_protocol::audio_group_is_valid)
        }
        AudioMixerOperation::RenameGroup { group, name } => {
            fm_protocol::audio_group_is_valid(*group)
                && fm_protocol::audio_label_is_valid(name, false)
        }
        AudioMixerOperation::SetGroupLevel {
            group,
            gain_millidb,
            ..
        } => fm_protocol::audio_group_is_valid(*group) && gain_is_valid(*gain_millidb),
        AudioMixerOperation::SetGroupSolo { group, .. } => {
            fm_protocol::audio_group_is_valid(*group)
        }
        AudioMixerOperation::SetGroupParent { group, parent } => {
            fm_protocol::audio_group_is_valid(*group)
                && parent.is_none_or(fm_protocol::audio_group_is_valid)
                && view.audio_mixer.parent_is_acyclic(*group, *parent)
        }
        AudioMixerOperation::SetSoloMode { .. } | AudioMixerOperation::SetAuxBusOmt { .. } => true,
        AudioMixerOperation::SetMonitorDevice { device }
        | AudioMixerOperation::SetAuxBusDevice { device, .. } => device
            .as_deref()
            .is_none_or(fm_protocol::audio_monitor_device_is_valid),
        AudioMixerOperation::SetMonitorLevel { gain_millidb, .. }
        | AudioMixerOperation::SetAuxBusLevel { gain_millidb, .. } => gain_is_valid(*gain_millidb),
        AudioMixerOperation::SetStripDsp { target, chain, .. } => {
            chain.validate().is_ok() && dsp_target_known(view, *target)
        }
        AudioMixerOperation::ResetLoudness { target } => dsp_target_known(view, *target),
        AudioMixerOperation::RenameAuxBus { name, .. } => {
            fm_protocol::audio_label_is_valid(name, false)
        }
        AudioMixerOperation::SetAuxBusDsp { chain, .. } => chain.validate().is_ok(),
        AudioMixerOperation::SetOutputBus { output, .. } => view
            .outputs
            .iter()
            .any(|candidate| candidate.output == output.to_domain()),
        AudioMixerOperation::SetOutputMixMinus { output, input } => {
            view.outputs
                .iter()
                .any(|candidate| candidate.output == output.to_domain())
                && input.as_ref().is_none_or(&known)
        }
        AudioMixerOperation::SetPluginChain { target, slots } => {
            plugin_target_known(view, *target) && plugin_slots_are_valid(slots)
        }
    };
    if valid {
        Ok(())
    } else {
        Err(Refusal::StateDisallows)
    }
}

fn dsp_target_known(view: &ClientView, target: AudioDspTarget) -> bool {
    strip_dsp_target_known(view, domain_dsp_target(target))
}

fn plugin_target_known(view: &ClientView, target: AudioDspTarget) -> bool {
    match target {
        AudioDspTarget::Master => true,
        AudioDspTarget::Input(input) => view.inputs.contains(&input.to_domain()),
        AudioDspTarget::Aux(_) => false,
    }
}

fn plugin_slots_are_valid(slots: &[fm_protocol::PluginChainSlot]) -> bool {
    if slots.len() > fm_protocol::MAX_PROTOCOL_PLUGIN_SLOTS {
        return false;
    }
    let mut ids = BTreeSet::new();
    slots.iter().all(|slot| {
        fm_protocol::PluginChainSlot::plugin_id_is_valid(&slot.plugin)
            && ids.insert(slot.plugin.as_str())
    })
}

const fn gain_is_valid(gain_millidb: i32) -> bool {
    gain_millidb >= MIN_GAIN_MILLIDB && gain_millidb <= MAX_GAIN_MILLIDB
}

const fn balance_is_valid(basis_points: i32) -> bool {
    basis_points >= MIN_BALANCE_BASIS_POINTS && basis_points <= MAX_BALANCE_BASIS_POINTS
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU64;
    use core::num::NonZeroU128;
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        AudioDspTarget, AudioMixerOperation, CommandPayload, EngineIdentity, FadeToBlackPosition,
        FadeToBlackState, GradeGesture, PluginChainSlot, TransitionFavoriteStatus, WireInputId,
        WireOutputId,
    };
    use fm_types::audio_bus::{AudioSends, AuxBusNumber, BusSendState, SendTap};
    use fm_types::strip_dsp::{StripDsp, StripDspPreset, StripDspTarget};
    use fm_types::{InputId, OutputId, ProjectId};

    use super::*;
    use crate::command_queue::{PendingQueue, QueueFull};
    use crate::strip_dsp::set_operation;
    use crate::{
        BusSelection, ClientView, EditLocks, InputAudioStripStatus, ManualTransitionStatus,
        OutputStatus, ProjectCursor, SwitcherState,
    };

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn wire_input(value: u128) -> WireInputId {
        WireInputId::new(NonZeroU128::new(value).unwrap())
    }

    fn output(value: u128) -> OutputId {
        OutputId::new(NonZeroU128::new(value).unwrap())
    }

    fn wire_output(value: u128) -> WireOutputId {
        WireOutputId::new(NonZeroU128::new(value).unwrap())
    }

    fn strip_entry(input: InputId, gain_millidb: i32, sends: AudioSends) -> InputAudioStripStatus {
        InputAudioStripStatus {
            input,
            gain_millidb,
            balance_basis_points: 0,
            pan_basis_points: 0,
            group: None,
            muted: false,
            soloed: false,
            follow_video: true,
            delay_samples: 0,
            sends,
        }
    }

    fn fixture_sends() -> AudioSends {
        AudioSends::MASTER.with_aux_send(
            AuxBusNumber::ALL[0],
            BusSendState {
                enabled: true,
                level_millidb: -6_000,
                tap: SendTap::PreFader,
            },
        )
    }

    fn view_with(strips: Vec<InputAudioStripStatus>, outputs: Vec<OutputStatus>) -> ClientView {
        let inputs = strips.iter().map(|strip| strip.input).collect::<Vec<_>>();
        let input_names = inputs
            .iter()
            .map(|input| format!("Input {}", input.get()))
            .collect::<Vec<_>>();
        let selection = BusSelection::new(inputs[0], inputs[0]);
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
            input_names,
            outputs,
            input_audio_strips: strips,
            stingers: Vec::new(),
            streams: Vec::new(),
            recordings: Vec::new(),
            desired_overlays: Vec::new(),
            realized_overlays: Vec::new(),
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

    fn fixture_view() -> ClientView {
        let strips = vec![
            InputAudioStripStatus {
                input: input(1),
                gain_millidb: -3_000,
                balance_basis_points: 1_500,
                pan_basis_points: -2_000,
                group: Some(2),
                muted: true,
                soloed: false,
                follow_video: true,
                delay_samples: 120,
                sends: fixture_sends(),
            },
            strip_entry(input(2), 0, AudioSends::MASTER),
        ];
        let outputs = vec![OutputStatus {
            output: output(1),
            name: "Main".into(),
            aux_bus: None,
            mix_minus: None,
        }];
        view_with(strips, outputs)
    }

    const fn gate(connection: StudioConnectionStatus) -> MixerGate {
        MixerGate {
            connection_status: connection,
            has_view: true,
            can_control_audio: true,
            can_edit_project: true,
        }
    }

    fn gate_for(view: &ClientView, audio: bool, edit: bool) -> MixerGate {
        MixerGate::from_control(ControlGate::from_switcher(
            StudioConnectionStatus::Ready,
            Some(view),
            SessionPermissions {
                select_preview: false,
                transition: false,
                control_audio: audio,
                edit_project: edit,
            },
        ))
    }

    fn gesture(token: u64, continues: bool) -> GradeGesture {
        GradeGesture {
            token: NonZeroU64::new(token).unwrap(),
            continues,
        }
    }

    #[test]
    fn connection_view_and_permissions_map_to_typed_refusals() {
        for (connection, refusal) in [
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
            let gate = gate(connection);
            assert_eq!(gate.audio_refusal(), Some(refusal));
            assert_eq!(gate.edit_refusal(), Some(refusal));
            assert_eq!(
                gate.availability(),
                MixerAvailability {
                    audio: false,
                    project_edit: false,
                    output_devices: false,
                }
            );
        }
        assert_eq!(gate(StudioConnectionStatus::Ready).audio_refusal(), None);
        assert_eq!(gate(StudioConnectionStatus::Ready).edit_refusal(), None);

        let no_view = MixerGate {
            has_view: false,
            ..gate(StudioConnectionStatus::Ready)
        };
        assert_eq!(no_view.audio_refusal(), Some(Refusal::NotSynchronized));
        assert_eq!(no_view.edit_refusal(), Some(Refusal::NotSynchronized));

        let audio_only = MixerGate {
            can_control_audio: true,
            can_edit_project: false,
            ..gate(StudioConnectionStatus::Ready)
        };
        assert_eq!(audio_only.audio_refusal(), None);
        assert_eq!(
            audio_only.edit_refusal(),
            Some(Refusal::PermissionDenied(ControlPermission::EditProject))
        );
        assert_eq!(
            audio_only.availability(),
            MixerAvailability {
                audio: true,
                project_edit: false,
                output_devices: false,
            }
        );

        let edit_only = MixerGate {
            can_control_audio: false,
            can_edit_project: true,
            ..gate(StudioConnectionStatus::Ready)
        };
        assert_eq!(
            edit_only.audio_refusal(),
            Some(Refusal::PermissionDenied(ControlPermission::ControlAudio))
        );
        assert_eq!(edit_only.edit_refusal(), None);
        assert_eq!(
            edit_only.availability(),
            MixerAvailability {
                audio: false,
                project_edit: true,
                output_devices: false,
            }
        );

        let all = gate(StudioConnectionStatus::Ready);
        assert_eq!(
            mixer_availability(all),
            MixerAvailability {
                audio: true,
                project_edit: true,
                output_devices: true,
            }
        );

        let control = ControlGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::all(),
        );
        let converted = MixerGate::from_control(control).control_gate();
        assert!(converted.permissions.control_audio);
        assert!(converted.permissions.edit_project);
        assert_eq!(converted.connection, StudioConnectionStatus::Ready);
        assert_eq!(
            Refusal::PermissionDenied(ControlPermission::ControlAudio).english(),
            "this session lacks the control_audio permission"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one refusal matrix across every mixer value rule
    fn resolve_gates_every_mixer_intent_and_refuses_invalid_values() {
        let view = fixture_view();
        let all = gate_for(&view, true, true);
        let audio_only = gate_for(&view, true, false);
        let edit_only = gate_for(&view, false, true);

        // Every typed live intent resolves under control_audio.
        let strip = MixerIntent::SetInputAudioStrip {
            input: input(1),
            update: InputAudioStripUpdate {
                muted: Some(false),
                ..InputAudioStripUpdate::default()
            },
        };
        for intent in [
            strip.clone(),
            MixerIntent::SetAudioStripLabel {
                input: input(2),
                label: String::new(),
            },
            MixerIntent::SetAudioStripGroup {
                input: input(1),
                group: None,
            },
            MixerIntent::RenameAudioGroup {
                group: 2,
                name: "Mics".into(),
            },
            MixerIntent::SetAudioGroupLevel {
                group: 1,
                gain_millidb: MAX_GAIN_MILLIDB,
                muted: true,
            },
            MixerIntent::SetMonitorLevel {
                gain_millidb: MIN_GAIN_MILLIDB,
                muted: false,
            },
            MixerIntent::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[6],
                gain_millidb: 0,
                muted: true,
            },
            MixerIntent::SetStripDsp {
                target: StripDspTarget::Master,
                chain: StripDsp::DEFAULT,
                gesture: None,
            },
        ] {
            assert_eq!(all.resolve(Some(&view), intent.clone()), Ok(intent.clone()));
            assert_eq!(
                audio_only.resolve(Some(&view), intent.clone()),
                Ok(intent.clone())
            );
            assert_eq!(
                edit_only.resolve(Some(&view), intent),
                Err(Refusal::PermissionDenied(ControlPermission::ControlAudio))
            );
        }

        // The bus window's project edits need edit_project in the model's
        // current-gating adapter; server authorization still uses
        // control_audio for the payload.
        let rename_bus = MixerIntent::AudioMixer(AudioMixerOperation::RenameAuxBus {
            bus: AuxBusNumber::ALL[0],
            name: "Mics".into(),
        });
        assert_eq!(rename_bus.permission(), ControlPermission::EditProject);
        assert_eq!(
            all.resolve(Some(&view), rename_bus.clone()),
            Ok(rename_bus.clone())
        );
        assert_eq!(
            edit_only.resolve(Some(&view), rename_bus.clone()),
            Ok(rename_bus.clone())
        );
        assert_eq!(
            audio_only.resolve(Some(&view), rename_bus),
            Err(Refusal::PermissionDenied(ControlPermission::EditProject))
        );
        for operation in [
            AudioMixerOperation::SetAuxBusDsp {
                bus: AuxBusNumber::ALL[0],
                chain: Box::new(StripDsp::DEFAULT),
            },
            AudioMixerOperation::SetAuxBusDevice {
                bus: AuxBusNumber::ALL[0],
                device: None,
            },
            AudioMixerOperation::SetAuxBusOmt {
                bus: AuxBusNumber::ALL[0],
                omt: true,
            },
            AudioMixerOperation::SetOutputBus {
                output: wire_output(1),
                bus: None,
            },
            AudioMixerOperation::SetOutputMixMinus {
                output: wire_output(1),
                input: None,
            },
        ] {
            assert_eq!(
                MixerIntent::AudioMixer(operation).permission(),
                ControlPermission::EditProject
            );
        }

        // A missing view is refused even if the gate claims one.
        assert_eq!(
            all.resolve(
                None,
                MixerIntent::SetMonitorLevel {
                    gain_millidb: 0,
                    muted: false
                }
            ),
            Err(Refusal::NotSynchronized)
        );

        // Stale inputs and out-of-range mixer values have typed refusals.
        for (intent, refusal) in [
            (
                MixerIntent::SetInputAudioStrip {
                    input: input(9),
                    update: InputAudioStripUpdate::default(),
                },
                Refusal::UnknownInput(input(9)),
            ),
            (
                MixerIntent::SetAudioStripLabel {
                    input: input(9),
                    label: "Host".into(),
                },
                Refusal::UnknownInput(input(9)),
            ),
            (
                MixerIntent::SetAudioStripGroup {
                    input: input(2),
                    group: Some(5),
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::RenameAudioGroup {
                    group: 0,
                    name: "Mics".into(),
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::RenameAudioGroup {
                    group: 1,
                    name: "   ".into(),
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::SetAudioStripLabel {
                    input: input(1),
                    label: "x".repeat(fm_protocol::MAX_AUDIO_LABEL_BYTES + 1),
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::SetAudioGroupLevel {
                    group: 1,
                    gain_millidb: MAX_GAIN_MILLIDB + 1,
                    muted: false,
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::SetMonitorLevel {
                    gain_millidb: MIN_GAIN_MILLIDB - 1,
                    muted: false,
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::SetAuxBusLevel {
                    bus: AuxBusNumber::ALL[0],
                    gain_millidb: MAX_GAIN_MILLIDB + 1,
                    muted: false,
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::SetStripDsp {
                    target: StripDspTarget::Input(input(9)),
                    chain: StripDsp::DEFAULT,
                    gesture: None,
                },
                Refusal::UnknownInput(input(9)),
            ),
            (
                MixerIntent::SetInputAudioStrip {
                    input: input(1),
                    update: InputAudioStripUpdate {
                        gain_millidb: Some(MAX_GAIN_MILLIDB + 1),
                        ..InputAudioStripUpdate::default()
                    },
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::SetInputAudioStrip {
                    input: input(1),
                    update: InputAudioStripUpdate {
                        balance_basis_points: Some(MAX_BALANCE_BASIS_POINTS + 1),
                        ..InputAudioStripUpdate::default()
                    },
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::SetInputAudioStrip {
                    input: input(1),
                    update: InputAudioStripUpdate {
                        pan_basis_points: Some(MIN_BALANCE_BASIS_POINTS - 1),
                        ..InputAudioStripUpdate::default()
                    },
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::SetInputAudioStrip {
                    input: input(1),
                    update: InputAudioStripUpdate {
                        delay_samples: Some(MAX_STRIP_DELAY_SAMPLES + 1),
                        ..InputAudioStripUpdate::default()
                    },
                },
                Refusal::StateDisallows,
            ),
            (
                MixerIntent::SetInputAudioStrip {
                    input: input(1),
                    update: InputAudioStripUpdate {
                        sends: Some(AudioSends::MASTER.with_aux_send(
                            AuxBusNumber::ALL[0],
                            BusSendState {
                                enabled: true,
                                level_millidb: BusSendState::MAX_LEVEL_MILLIDB + 1,
                                tap: SendTap::PostFader,
                            },
                        )),
                        ..InputAudioStripUpdate::default()
                    },
                },
                Refusal::StateDisallows,
            ),
        ] {
            assert_eq!(all.resolve(Some(&view), intent), Err(refusal));
        }

        // A malformed DSP chain is refused; a valid chain on an aux bus is
        // accepted.
        let mut invalid_chain = StripDsp::DEFAULT;
        invalid_chain.high_pass.frequency_hz = 1;
        assert_eq!(
            all.resolve(
                Some(&view),
                MixerIntent::SetStripDsp {
                    target: StripDspTarget::Master,
                    chain: invalid_chain,
                    gesture: None,
                }
            ),
            Err(Refusal::StateDisallows)
        );
        assert!(
            all.resolve(
                Some(&view),
                MixerIntent::SetStripDsp {
                    target: StripDspTarget::Aux(AuxBusNumber::ALL[0]),
                    chain: StripDsp::DEFAULT,
                    gesture: None,
                }
            )
            .is_ok()
        );
        assert_eq!(
            all.resolve(
                Some(&view),
                MixerIntent::AudioMixer(AudioMixerOperation::SetOutputBus {
                    output: wire_output(9),
                    bus: None,
                })
            ),
            Err(Refusal::StateDisallows)
        );

        // Group nesting stays acyclic, and aux buses carry no plugin chain.
        let mut cyclic = view.clone();
        cyclic.audio_mixer.groups[0].parent = Some(2);
        assert_eq!(
            gate_for(&cyclic, true, true).resolve(
                Some(&cyclic),
                MixerIntent::AudioMixer(AudioMixerOperation::SetGroupParent {
                    group: 2,
                    parent: Some(1),
                })
            ),
            Err(Refusal::StateDisallows)
        );
        assert_eq!(
            all.resolve(
                Some(&view),
                MixerIntent::AudioMixer(AudioMixerOperation::SetPluginChain {
                    target: AudioDspTarget::Aux(AuxBusNumber::ALL[0]),
                    slots: Vec::<PluginChainSlot>::new(),
                })
            ),
            Err(Refusal::StateDisallows)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // exact payload table for every intent family
    fn payloads_map_exactly_for_every_mixer_intent() {
        let view = fixture_view();
        let sends = fixture_sends();
        let strip_update = InputAudioStripUpdate {
            soloed: Some(true),
            delay_samples: Some(480),
            ..InputAudioStripUpdate::default()
        };
        assert_eq!(
            MixerIntent::SetInputAudioStrip {
                input: input(1),
                update: strip_update,
            }
            .command_payload(Some(&view)),
            Ok(CommandPayload::SetInputAudioStrip {
                input: wire_input(1),
                gain_millidb: -3_000,
                balance_basis_points: 1_500,
                pan_basis_points: -2_000,
                muted: true,
                soloed: true,
                follow_video: true,
                delay_samples: 480,
                sends,
            })
        );
        assert_eq!(
            MixerIntent::SetInputAudioStrip {
                input: input(1),
                update: strip_update,
            }
            .command_payload(None),
            Err(Refusal::NotSynchronized)
        );
        assert_eq!(
            MixerIntent::SetInputAudioStrip {
                input: input(9),
                update: strip_update,
            }
            .command_payload(Some(&view)),
            Err(Refusal::UnknownInput(input(9)))
        );

        assert_eq!(
            MixerIntent::SetAudioStripLabel {
                input: input(2),
                label: "Host".into(),
            }
            .command_payload(None),
            Ok(CommandPayload::AudioMixer(AudioMixerOperation::SetLabel {
                input: wire_input(2),
                label: "Host".into(),
            }))
        );
        assert_eq!(
            MixerIntent::SetAudioStripGroup {
                input: input(1),
                group: Some(3),
            }
            .command_payload(None),
            Ok(CommandPayload::AudioMixer(AudioMixerOperation::SetGroup {
                input: wire_input(1),
                group: Some(3),
            }))
        );
        assert_eq!(
            MixerIntent::RenameAudioGroup {
                group: 2,
                name: "Mics".into(),
            }
            .command_payload(None),
            Ok(CommandPayload::AudioMixer(
                AudioMixerOperation::RenameGroup {
                    group: 2,
                    name: "Mics".into(),
                }
            ))
        );
        assert_eq!(
            MixerIntent::SetAudioGroupLevel {
                group: 2,
                gain_millidb: -6_000,
                muted: true,
            }
            .command_payload(None),
            Ok(CommandPayload::AudioMixer(
                AudioMixerOperation::SetGroupLevel {
                    group: 2,
                    gain_millidb: -6_000,
                    muted: true,
                }
            ))
        );
        assert_eq!(
            MixerIntent::SetMonitorLevel {
                gain_millidb: -12_000,
                muted: false,
            }
            .command_payload(None),
            Ok(CommandPayload::AudioMixer(
                AudioMixerOperation::SetMonitorLevel {
                    gain_millidb: -12_000,
                    muted: false,
                }
            ))
        );
        assert_eq!(
            MixerIntent::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[0],
                gain_millidb: -3_000,
                muted: true,
            }
            .command_payload(None),
            Ok(CommandPayload::AudioMixer(
                AudioMixerOperation::SetAuxBusLevel {
                    bus: AuxBusNumber::ALL[0],
                    gain_millidb: -3_000,
                    muted: true,
                }
            ))
        );

        let chain = StripDspPreset::Voice.chain();
        let gesture = GradeGesture {
            token: NonZeroU64::new(7).unwrap(),
            continues: false,
        };
        for (target, wire_target) in [
            (StripDspTarget::Master, AudioDspTarget::Master),
            (
                StripDspTarget::Input(input(1)),
                AudioDspTarget::Input(wire_input(1)),
            ),
            (
                StripDspTarget::Aux(AuxBusNumber::ALL[2]),
                AudioDspTarget::Aux(AuxBusNumber::ALL[2]),
            ),
        ] {
            assert_eq!(
                MixerIntent::SetStripDsp {
                    target,
                    chain,
                    gesture: Some(gesture),
                }
                .command_payload(None),
                Ok(CommandPayload::AudioMixer(set_operation(
                    target,
                    chain,
                    Some(gesture),
                )))
            );
            assert_eq!(
                CommandPayload::AudioMixer(set_operation(target, chain, Some(gesture))),
                CommandPayload::AudioMixer(AudioMixerOperation::SetStripDsp {
                    target: wire_target,
                    chain: Box::new(chain),
                    gesture: Some(gesture),
                })
            );
        }

        let reset = AudioMixerOperation::ResetLoudness {
            target: AudioDspTarget::Master,
        };
        assert_eq!(
            MixerIntent::AudioMixer(reset.clone()).command_payload(None),
            Ok(CommandPayload::AudioMixer(reset))
        );
    }

    #[test]
    fn raw_operations_normalize_into_typed_mixer_intents() {
        let chain = StripDspPreset::Voice.chain();
        let gesture = Some(gesture(7, false));
        assert_eq!(
            MixerIntent::from(AudioMixerOperation::SetLabel {
                input: wire_input(2),
                label: "Host".into(),
            }),
            MixerIntent::SetAudioStripLabel {
                input: input(2),
                label: "Host".into(),
            }
        );
        assert_eq!(
            MixerIntent::from(AudioMixerOperation::SetGroup {
                input: wire_input(2),
                group: Some(1),
            }),
            MixerIntent::SetAudioStripGroup {
                input: input(2),
                group: Some(1),
            }
        );
        assert_eq!(
            MixerIntent::from(AudioMixerOperation::RenameGroup {
                group: 1,
                name: "Mics".into(),
            }),
            MixerIntent::RenameAudioGroup {
                group: 1,
                name: "Mics".into(),
            }
        );
        assert_eq!(
            MixerIntent::from(AudioMixerOperation::SetGroupLevel {
                group: 1,
                gain_millidb: -1_000,
                muted: true,
            }),
            MixerIntent::SetAudioGroupLevel {
                group: 1,
                gain_millidb: -1_000,
                muted: true,
            }
        );
        assert_eq!(
            MixerIntent::from(AudioMixerOperation::SetMonitorLevel {
                gain_millidb: -1_000,
                muted: true,
            }),
            MixerIntent::SetMonitorLevel {
                gain_millidb: -1_000,
                muted: true,
            }
        );
        assert_eq!(
            MixerIntent::from(AudioMixerOperation::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[3],
                gain_millidb: -1_000,
                muted: true,
            }),
            MixerIntent::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[3],
                gain_millidb: -1_000,
                muted: true,
            }
        );
        assert_eq!(
            MixerIntent::from(AudioMixerOperation::SetStripDsp {
                target: AudioDspTarget::Input(wire_input(2)),
                chain: Box::new(chain),
                gesture,
            }),
            MixerIntent::SetStripDsp {
                target: StripDspTarget::Input(input(2)),
                chain,
                gesture,
            }
        );
        let rename_bus = AudioMixerOperation::RenameAuxBus {
            bus: AuxBusNumber::ALL[0],
            name: "Mics".into(),
        };
        assert_eq!(
            MixerIntent::from(rename_bus.clone()),
            MixerIntent::AudioMixer(rename_bus)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one coalescing matrix across every replaceable value
    fn coalescing_merges_only_replaceable_values_and_never_crosses_boundaries() {
        // Strip-level updates merge changed fields only for the same input,
        // with incoming fields winning and `None` preserving the earlier value.
        let mut strip = MixerIntent::SetInputAudioStrip {
            input: input(1),
            update: InputAudioStripUpdate {
                gain_millidb: Some(-100),
                muted: Some(true),
                delay_samples: Some(10),
                ..InputAudioStripUpdate::default()
            },
        };
        assert!(coalesce_adjacent(
            &mut strip,
            &MixerIntent::SetInputAudioStrip {
                input: input(1),
                update: InputAudioStripUpdate {
                    gain_millidb: Some(-200),
                    balance_basis_points: Some(50),
                    soloed: Some(true),
                    ..InputAudioStripUpdate::default()
                },
            }
        ));
        assert_eq!(
            strip,
            MixerIntent::SetInputAudioStrip {
                input: input(1),
                update: InputAudioStripUpdate {
                    gain_millidb: Some(-200),
                    balance_basis_points: Some(50),
                    pan_basis_points: None,
                    muted: Some(true),
                    soloed: Some(true),
                    follow_video: None,
                    delay_samples: Some(10),
                    sends: None,
                },
            }
        );
        let before = strip.clone();
        assert!(!coalesce_adjacent(
            &mut strip,
            &MixerIntent::SetInputAudioStrip {
                input: input(2),
                update: InputAudioStripUpdate {
                    gain_millidb: Some(500),
                    ..InputAudioStripUpdate::default()
                },
            }
        ));
        assert_eq!(strip, before);
        assert!(InputAudioStripUpdate::default().is_empty());

        // Group faders merge per group.
        let mut group = MixerIntent::SetAudioGroupLevel {
            group: 2,
            gain_millidb: -1_000,
            muted: false,
        };
        assert!(coalesce_adjacent(
            &mut group,
            &MixerIntent::SetAudioGroupLevel {
                group: 2,
                gain_millidb: -2_000,
                muted: true,
            }
        ));
        assert_eq!(
            group,
            MixerIntent::SetAudioGroupLevel {
                group: 2,
                gain_millidb: -2_000,
                muted: true,
            }
        );
        let before = group.clone();
        assert!(!coalesce_adjacent(
            &mut group,
            &MixerIntent::SetAudioGroupLevel {
                group: 3,
                gain_millidb: 0,
                muted: false,
            }
        ));
        assert_eq!(group, before);

        // Monitor level is a single replaceable value.
        let mut monitor = MixerIntent::SetMonitorLevel {
            gain_millidb: -1_000,
            muted: false,
        };
        assert!(coalesce_adjacent(
            &mut monitor,
            &MixerIntent::SetMonitorLevel {
                gain_millidb: -2_000,
                muted: true,
            }
        ));
        assert_eq!(
            monitor,
            MixerIntent::SetMonitorLevel {
                gain_millidb: -2_000,
                muted: true,
            }
        );

        // Aux-bus levels merge per bus.
        let mut aux = MixerIntent::SetAuxBusLevel {
            bus: AuxBusNumber::ALL[0],
            gain_millidb: 100,
            muted: false,
        };
        assert!(coalesce_adjacent(
            &mut aux,
            &MixerIntent::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[0],
                gain_millidb: 200,
                muted: true,
            }
        ));
        assert_eq!(
            aux,
            MixerIntent::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[0],
                gain_millidb: 200,
                muted: true,
            }
        );
        let before = aux.clone();
        assert!(!coalesce_adjacent(
            &mut aux,
            &MixerIntent::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[1],
                gain_millidb: 300,
                muted: false,
            }
        ));
        assert_eq!(aux, before);

        // Strip DSP merges only the chain of the same target and gesture
        // token, keeping the queued set's gesture (so its first set still
        // opens the drag's undo step).
        let target = StripDspTarget::Input(input(1));
        let mut chain_b = StripDsp::DEFAULT;
        chain_b.compressor.enabled = true;
        chain_b.compressor.threshold_millidb = -10_000;
        let chain_c = StripDspPreset::Music.chain();
        let gesture7 = GradeGesture {
            token: NonZeroU64::new(7).unwrap(),
            continues: false,
        };
        let gesture7_continuation = GradeGesture {
            token: NonZeroU64::new(7).unwrap(),
            continues: true,
        };
        let gesture8 = GradeGesture {
            token: NonZeroU64::new(8).unwrap(),
            continues: false,
        };
        let mut dsp = MixerIntent::SetStripDsp {
            target,
            chain: StripDsp::DEFAULT,
            gesture: Some(gesture7),
        };
        assert!(coalesce_adjacent(
            &mut dsp,
            &MixerIntent::SetStripDsp {
                target,
                chain: chain_b,
                gesture: Some(gesture7_continuation),
            }
        ));
        assert_eq!(
            dsp,
            MixerIntent::SetStripDsp {
                target,
                chain: chain_b,
                gesture: Some(gesture7),
            }
        );
        let before = dsp.clone();
        for incoming in [
            MixerIntent::SetStripDsp {
                target,
                chain: chain_c,
                gesture: Some(gesture8),
            },
            MixerIntent::SetStripDsp {
                target: StripDspTarget::Master,
                chain: chain_c,
                gesture: Some(gesture7),
            },
            MixerIntent::SetStripDsp {
                target,
                chain: chain_c,
                gesture: None,
            },
            MixerIntent::SetAudioStripLabel {
                input: input(1),
                label: "Host".into(),
            },
        ] {
            assert!(!coalesce_adjacent(&mut dsp, &incoming));
            assert_eq!(dsp, before);
        }
        let mut click = MixerIntent::SetStripDsp {
            target: StripDspTarget::Master,
            chain: StripDsp::DEFAULT,
            gesture: None,
        };
        assert!(coalesce_adjacent(
            &mut click,
            &MixerIntent::SetStripDsp {
                target: StripDspTarget::Master,
                chain: chain_c,
                gesture: None,
            }
        ));
        assert_eq!(
            click,
            MixerIntent::SetStripDsp {
                target: StripDspTarget::Master,
                chain: chain_c,
                gesture: None,
            }
        );

        // Labels, assignments and renames are ordered edits, never merged.
        for (mut tail, incoming) in [
            (
                MixerIntent::SetAudioStripLabel {
                    input: input(1),
                    label: "A".into(),
                },
                MixerIntent::SetAudioStripLabel {
                    input: input(1),
                    label: "B".into(),
                },
            ),
            (
                MixerIntent::SetAudioStripLabel {
                    input: input(1),
                    label: "A".into(),
                },
                MixerIntent::SetAudioStripLabel {
                    input: input(1),
                    label: "A".into(),
                },
            ),
            (
                MixerIntent::SetAudioStripGroup {
                    input: input(1),
                    group: Some(1),
                },
                MixerIntent::SetAudioStripGroup {
                    input: input(1),
                    group: Some(2),
                },
            ),
            (
                MixerIntent::RenameAudioGroup {
                    group: 1,
                    name: "A".into(),
                },
                MixerIntent::RenameAudioGroup {
                    group: 1,
                    name: "B".into(),
                },
            ),
            (
                MixerIntent::AudioMixer(AudioMixerOperation::ResetLoudness {
                    target: AudioDspTarget::Master,
                }),
                MixerIntent::AudioMixer(AudioMixerOperation::ResetLoudness {
                    target: AudioDspTarget::Master,
                }),
            ),
        ] {
            let before = tail.clone();
            assert!(!coalesce_adjacent(&mut tail, &incoming));
            assert_eq!(tail, before);
        }

        // Raw `AudioMixer` operations keep the worker's replaceable-value
        // coalescing for monitor level, aux level and strip DSP.
        let mut raw_monitor = MixerIntent::AudioMixer(AudioMixerOperation::SetMonitorLevel {
            gain_millidb: -1_000,
            muted: false,
        });
        assert!(coalesce_adjacent(
            &mut raw_monitor,
            &MixerIntent::AudioMixer(AudioMixerOperation::SetMonitorLevel {
                gain_millidb: -2_000,
                muted: true,
            })
        ));
        assert_eq!(
            raw_monitor,
            MixerIntent::AudioMixer(AudioMixerOperation::SetMonitorLevel {
                gain_millidb: -2_000,
                muted: true,
            })
        );

        let mut raw_aux = MixerIntent::AudioMixer(AudioMixerOperation::SetAuxBusLevel {
            bus: AuxBusNumber::ALL[0],
            gain_millidb: 100,
            muted: false,
        });
        assert!(coalesce_adjacent(
            &mut raw_aux,
            &MixerIntent::AudioMixer(AudioMixerOperation::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[0],
                gain_millidb: 200,
                muted: true,
            })
        ));
        assert_eq!(
            raw_aux,
            MixerIntent::AudioMixer(AudioMixerOperation::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[0],
                gain_millidb: 200,
                muted: true,
            })
        );
        let before = raw_aux.clone();
        assert!(!coalesce_adjacent(
            &mut raw_aux,
            &MixerIntent::AudioMixer(AudioMixerOperation::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[1],
                gain_millidb: 300,
                muted: false,
            })
        ));
        assert_eq!(raw_aux, before);

        let mut raw_dsp = MixerIntent::AudioMixer(AudioMixerOperation::SetStripDsp {
            target: AudioDspTarget::Input(wire_input(1)),
            chain: Box::new(StripDsp::DEFAULT),
            gesture: Some(gesture7),
        });
        assert!(coalesce_adjacent(
            &mut raw_dsp,
            &MixerIntent::AudioMixer(AudioMixerOperation::SetStripDsp {
                target: AudioDspTarget::Input(wire_input(1)),
                chain: Box::new(chain_b),
                gesture: Some(gesture7_continuation),
            })
        ));
        assert_eq!(
            raw_dsp,
            MixerIntent::AudioMixer(AudioMixerOperation::SetStripDsp {
                target: AudioDspTarget::Input(wire_input(1)),
                chain: Box::new(chain_b),
                gesture: Some(gesture7),
            })
        );
        let before = raw_dsp.clone();
        assert!(!coalesce_adjacent(
            &mut raw_dsp,
            &MixerIntent::AudioMixer(AudioMixerOperation::SetStripDsp {
                target: AudioDspTarget::Input(wire_input(1)),
                chain: Box::new(chain_c),
                gesture: Some(gesture8),
            })
        ));
        assert_eq!(raw_dsp, before);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one deterministic FIFO fixture with every boundary
    fn pending_queue_preserves_order_and_boundaries_deterministically() {
        let view = fixture_view();
        let runs = || {
            let mut queue = PendingQueue::new(10);
            let mut push = |intent: MixerIntent| {
                queue
                    .push_with(intent, coalesce_adjacent)
                    .expect("fixture fits the queue");
            };
            push(MixerIntent::SetInputAudioStrip {
                input: input(1),
                update: InputAudioStripUpdate {
                    muted: Some(false),
                    ..InputAudioStripUpdate::default()
                },
            });
            push(MixerIntent::SetInputAudioStrip {
                input: input(1),
                update: InputAudioStripUpdate {
                    gain_millidb: Some(-1_000),
                    ..InputAudioStripUpdate::default()
                },
            });
            // An ordered label edit keeps the next strip update separate.
            push(MixerIntent::SetAudioStripLabel {
                input: input(1),
                label: "Host".into(),
            });
            push(MixerIntent::SetInputAudioStrip {
                input: input(1),
                update: InputAudioStripUpdate {
                    soloed: Some(true),
                    ..InputAudioStripUpdate::default()
                },
            });
            push(MixerIntent::SetAudioGroupLevel {
                group: 2,
                gain_millidb: -500,
                muted: false,
            });
            push(MixerIntent::SetAudioGroupLevel {
                group: 2,
                gain_millidb: -750,
                muted: true,
            });
            push(MixerIntent::SetAudioGroupLevel {
                group: 3,
                gain_millidb: 0,
                muted: false,
            });
            push(MixerIntent::SetMonitorLevel {
                gain_millidb: -100,
                muted: false,
            });
            push(MixerIntent::SetMonitorLevel {
                gain_millidb: -200,
                muted: true,
            });
            push(MixerIntent::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[0],
                gain_millidb: 100,
                muted: false,
            });
            // Tail coalescing does not consume capacity; drop the earlier
            // aux entry by replacing the tail before adding bus B.
            push(MixerIntent::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[0],
                gain_millidb: 200,
                muted: true,
            });
            push(MixerIntent::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[1],
                gain_millidb: 300,
                muted: false,
            });
            let mut chain_b = StripDsp::DEFAULT;
            chain_b.limiter.enabled = true;
            chain_b.limiter.ceiling_millidb = -1_000;
            let chain_c = StripDspPreset::Voice.chain();
            let target = StripDspTarget::Input(input(1));
            push(MixerIntent::SetStripDsp {
                target,
                chain: StripDsp::DEFAULT,
                gesture: Some(gesture(7, false)),
            });
            push(MixerIntent::SetStripDsp {
                target,
                chain: chain_b,
                gesture: Some(gesture(7, true)),
            });
            push(MixerIntent::SetStripDsp {
                target,
                chain: chain_c,
                gesture: Some(gesture(8, false)),
            });
            let queued = queue.iter().cloned().collect::<Vec<_>>();
            let payloads = queue
                .drain()
                .map(|intent| intent.command_payload(Some(&view)).unwrap())
                .collect::<Vec<_>>();
            (queued, payloads)
        };
        let first = runs();
        let second = runs();
        assert_eq!(first, second);
        assert_eq!(first.0.len(), 10);

        let strip_payload = |gain_millidb, muted, soloed| CommandPayload::SetInputAudioStrip {
            input: wire_input(1),
            gain_millidb,
            balance_basis_points: 1_500,
            pan_basis_points: -2_000,
            muted,
            soloed,
            follow_video: true,
            delay_samples: 120,
            sends: fixture_sends(),
        };
        let strip_payloads = first
            .1
            .iter()
            .filter_map(|payload| {
                let CommandPayload::SetInputAudioStrip {
                    gain_millidb,
                    muted,
                    soloed,
                    ..
                } = payload
                else {
                    return None;
                };
                Some((*gain_millidb, *muted, *soloed))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            strip_payloads,
            [(-1_000, false, false), (-3_000, true, true)]
        );
        assert_eq!(first.1[0], strip_payload(-1_000, false, false));
        assert!(matches!(
            &first.1[1],
            CommandPayload::AudioMixer(AudioMixerOperation::SetLabel { input, label })
                if *input == wire_input(1) && label == "Host"
        ));
        assert_eq!(first.1[2], strip_payload(-3_000, true, true));
        assert_eq!(
            first.1[3],
            CommandPayload::AudioMixer(AudioMixerOperation::SetGroupLevel {
                group: 2,
                gain_millidb: -750,
                muted: true,
            })
        );
        assert_eq!(
            first.1[4],
            CommandPayload::AudioMixer(AudioMixerOperation::SetGroupLevel {
                group: 3,
                gain_millidb: 0,
                muted: false,
            })
        );
        assert_eq!(
            first.1[5],
            CommandPayload::AudioMixer(AudioMixerOperation::SetMonitorLevel {
                gain_millidb: -200,
                muted: true,
            })
        );
        assert_eq!(
            first.1[6],
            CommandPayload::AudioMixer(AudioMixerOperation::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[0],
                gain_millidb: 200,
                muted: true,
            })
        );
        assert_eq!(
            first.1[7],
            CommandPayload::AudioMixer(AudioMixerOperation::SetAuxBusLevel {
                bus: AuxBusNumber::ALL[1],
                gain_millidb: 300,
                muted: false,
            })
        );
        let mut expected_chain_b = StripDsp::DEFAULT;
        expected_chain_b.limiter.enabled = true;
        expected_chain_b.limiter.ceiling_millidb = -1_000;
        let target = StripDspTarget::Input(input(1));
        assert_eq!(
            first.1[8],
            CommandPayload::AudioMixer(AudioMixerOperation::SetStripDsp {
                target: AudioDspTarget::Input(wire_input(1)),
                chain: Box::new(expected_chain_b),
                gesture: Some(gesture(7, false)),
            })
        );
        assert_eq!(
            first.1[9],
            CommandPayload::AudioMixer(AudioMixerOperation::SetStripDsp {
                target: AudioDspTarget::Input(wire_input(1)),
                chain: Box::new(StripDspPreset::Voice.chain()),
                gesture: Some(gesture(8, false)),
            })
        );
        assert_eq!(
            first.0[8],
            MixerIntent::SetStripDsp {
                target,
                chain: expected_chain_b,
                gesture: Some(gesture(7, false)),
            }
        );

        // A full queue still accepts a coalescible replacement and refuses
        // an ordered intent with a typed saturation error.
        let mut saturated = PendingQueue::new(1);
        assert_eq!(
            saturated.push_with(
                MixerIntent::SetInputAudioStrip {
                    input: input(1),
                    update: InputAudioStripUpdate {
                        muted: Some(true),
                        ..InputAudioStripUpdate::default()
                    },
                },
                coalesce_adjacent,
            ),
            Ok(())
        );
        assert_eq!(
            saturated.push_with(
                MixerIntent::SetInputAudioStrip {
                    input: input(1),
                    update: InputAudioStripUpdate {
                        soloed: Some(true),
                        ..InputAudioStripUpdate::default()
                    },
                },
                coalesce_adjacent,
            ),
            Ok(())
        );
        assert_eq!(saturated.len(), 1);
        assert_eq!(
            saturated.push_with(
                MixerIntent::SetAudioStripLabel {
                    input: input(1),
                    label: "Host".into(),
                },
                coalesce_adjacent,
            ),
            Err(QueueFull)
        );
    }
}
