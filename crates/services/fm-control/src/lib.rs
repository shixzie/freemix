//! Authoritative, transport-independent command control and event resumption.
//!
//! The retained log in this crate is bounded memory, not filesystem durability.
//! Newly accepted records are returned to the caller so a persistence layer can
//! compose durable storage without coupling it to a transport.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    convert::Infallible,
    error::Error,
    fmt,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel},
    },
};

mod action_authority;
mod animation_preset;
mod audio_mixer;
mod automation;
mod capture;
mod cue;
mod display_output;
mod grade;
mod input_freeze;
mod input_lifecycle;
mod input_video_delay;
mod live_lan;
mod logical_output;
mod media;
mod media_list;
mod network_stream;
mod paged;
mod playlist;
mod reel;
mod replay;
mod safe_areas;
mod scene_animation;
mod scene_flatten;
mod scene_layer;
mod scope_monitor;
mod screen_capture;
mod script;
mod secondary_mix;
mod shortcut;
mod still;
mod stream_target;
mod system_audio;
mod title_animation;
mod title_layout;
mod transition;
pub use cue::{client_fire_payload, cue_engine_command, wire_list as wire_cue_list};
pub use input_lifecycle::{
    engine_edit as engine_input_lifecycle_edit, media_offline_reason, model_color, model_source,
    wire_color, wire_lifecycle, wire_operation as wire_input_lifecycle_operation, wire_source,
};
pub use media::{
    domain_media_operation, wire_media_events, wire_media_fault, wire_media_operation,
    wire_media_status,
};
pub use media_list::{
    MediaListLengths, media_list_engine_command, wire_status as wire_media_list_status,
};
pub use paged::PagedSourceReport;
pub use scene_animation::{
    scene_clip_fits_wire, scene_clip_from_wire, scene_clip_to_wire, scene_layout_to_wire,
};
pub use scene_layer::{
    domain_effects, domain_geometry, domain_key, domain_layer, engine_scene_layer_edit,
    quarter_turns, wire_crop, wire_effects, wire_geometry, wire_key, wire_layer_outline,
    wire_layer_source, wire_layer_spec, wire_mask, wire_scene_layer_edit,
};
pub use script::{run_status as script_run_status, script_engine_command, wire_script};
pub use shortcut::{domain_shortcut, shortcut_engine_command, wire_shortcut};
pub use title_animation::{title_clip_fits_wire, title_clip_from_wire, title_clip_to_wire};
pub use title_layout::title_layout_to_wire;
pub use transition::{
    domain_effect, domain_overlay_transition, domain_transition_kind, wire_favorite,
    wire_overlay_transition,
};

pub use automation::{
    ArmTimeAuthority, AuthorityResolver, AutomationBinding, AutomationError, AutomationIdentity,
    AutomationLimits, AutomationMissedOccurrences, AutomationPlane, AutomationRefusal,
    AutomationRefusalReason, AutomationRequest, AutomationResource, AutomationSource,
    AutomationSubmission, AutomationTick,
};

use fm_auth::{AuthorizationDenial, CommandClass, Policy, Principal};
use fm_command::{CommandReceipt, DurableEvent, IdempotencyKey, RejectionCode, Revision};
use fm_engine::{
    EditLockScope as EngineEditLockScope, Engine, EngineAcceptance, EngineActionMotion,
    EngineAudioMixerUpdate, EngineCommand, EngineCommandOutcome, EngineCrawlOperation, EngineError,
    EngineEvent, EngineFadeToBlackState, EngineInputAudioStripState, EngineInputSource,
    EngineManualTransitionKind, EngineManualTransitionPosition, EngineManualTransitionState,
    EnginePrepareOutcome, EngineScoreboardClock, EngineScoreboardOperation, EngineScoreboardPreset,
    EngineSnapshot, EngineTitle, EngineTitlePreviewOperation, EngineTitlePreviewPolicy,
    FrameResult, PreparedEngineExecution, SnapshotError,
    TitleAirRequirement as EngineTitleAirRequirement,
};
use fm_protocol::{
    CommandMessage, CommandPayload, CommandResult, EditHistoryStatus, EditLockScope,
    EditLockStatus, EngineIdentity, EventCursor, EventMessage, EventPayload, FadeToBlackPosition,
    FadeToBlackState, FieldIssue, GradeStateMessage, InputAudioStripStatus, InputStatus,
    LiveInputSource, ManualTransitionKind, ManualTransitionPosition, ManualTransitionState,
    ManualTransitionStatus, OutputStatus, OverlayBorderPreset as ProtocolOverlayBorder,
    OverlayPositionPreset as ProtocolOverlayPosition, OverlayStatus, PlaylistStateMessage,
    RecordingStatus, RuntimeEventMessage, RuntimeLifecycleEvent, ServerIdentity, SnapshotMessage,
    StingerAudioPolicy as ProtocolStingerAudioPolicy,
    StingerMissingMediaFallback as ProtocolStingerFallback, StingerReadiness, StingerStatus,
    StreamRealizedState, StreamStatus, TitleAirRequirement, TitleAnimationStateMessage,
    TitleFieldStatus, TitleFieldUpdate, TitleFieldValue, TitlePhase, TitleStateMessage,
    TitleSummary, WireInputId, WireMessage, WireOutputId, WireOverlayChannelId, WireRecorderSlot,
    WireStingerSlotId, WireStreamTargetId, WireTitleFieldId,
};
use fm_switcher::{
    MissingMediaFallback, OverlayBorderPreset as SwitcherOverlayBorder, OverlayChannelId,
    OverlayChannelState, OverlayPositionPreset as SwitcherOverlayPosition,
    OverlayTransitionKind as SwitcherOverlayTransition, RecorderSlot, StingerAudioPolicy,
    StingerDescriptor, StingerPreloadState, StingerSlotId, StreamTargetId,
};
use fm_titles::fm_animation::Phase;
use fm_titles::{Color as TitleColor, FieldId, FieldValue, ImageSource, TitleAir, TitleAirPhase};
use fm_types::InputId;
use fm_types::strip_dsp::StripDspTarget;

// The wire carries exactly the title values the engine holds, so the
// protocol's bounds must be the title domain's bounds.
const _: () = {
    assert!(fm_protocol::MAX_TITLE_FIELDS == fm_titles::MAX_TITLE_FIELDS);
    assert!(fm_protocol::MAX_TITLE_TEXT_CHARS == fm_titles::MAX_TITLE_TEXT_CHARS);
    assert!(fm_protocol::MAX_TITLE_CONTENT_BYTES == fm_titles::MAX_TITLE_CONTENT_BYTES);
};

/// Target-free authorization called before an engine command is constructed or validated.
pub trait AuthorizationHook {
    /// Authorizes one command category.
    ///
    /// # Errors
    ///
    /// Returns a safe, target-free denial when the principal lacks permission.
    fn authorize(
        &self,
        principal: &Principal,
        command: CommandClass,
    ) -> Result<(), AuthorizationDenial>;
}

impl AuthorizationHook for Policy {
    fn authorize(
        &self,
        principal: &Principal,
        command: CommandClass,
    ) -> Result<(), AuthorizationDenial> {
        Policy::authorize(self, principal, command)
    }
}

/// The command classes one command needs, resolved against engine state.
///
/// Every command needs its own target-free class. Undo and redo additionally
/// need the class of the edit they would revert or reapply, so history never
/// lets a role change configuration it could not change directly. A title take
/// that also saves field values edits project content as well as switching,
/// so it additionally needs `EditProject`.
///
/// Automation never runs with more authority than the session that starts
/// it: a script run and a cue GO additionally need the class of every
/// action they would perform, a GO including the actions its waits and
/// auto-follows run later on the daemon's clock, and an edit of a cue list
/// whose cue is waiting needs the classes its edit adds to what the waiting
/// chain will run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequiredClasses {
    primary: CommandClass,
    additional: action_authority::ClassSet,
}

impl RequiredClasses {
    fn resolve(
        engine: &Engine,
        payload: &CommandPayload,
        history_target: Option<&EngineCommand>,
    ) -> Self {
        let primary = command_class(payload);
        let mut additional = action_authority::ClassSet::default();
        additional.extend(additional_command_class(payload));
        additional.union(action_authority::action_classes(engine, payload));
        if let Some(target) = history_target.and_then(wire_edit_payload) {
            additional.insert(command_class(&target));
            additional.union(action_authority::action_classes(engine, &target));
        }
        Self {
            primary,
            additional,
        }
    }

    /// The payload's own target-free class.
    #[must_use]
    pub const fn primary(self) -> CommandClass {
        self.primary
    }

    /// Every further class the command needs, in `CommandClass`
    /// declaration order (it may repeat [`Self::primary`]).
    #[must_use]
    pub fn additional(self) -> Vec<CommandClass> {
        self.additional.iter().collect()
    }

    /// Authorizes every required class, the payload's own class first.
    ///
    /// # Errors
    ///
    /// Returns the first denial; it names the missing permission.
    pub fn authorize<A: AuthorizationHook + ?Sized>(
        self,
        authorizer: &A,
        principal: &Principal,
    ) -> Result<(), AuthorizationDenial> {
        authorizer.authorize(principal, self.primary)?;
        self.additional
            .iter()
            .try_for_each(|class| authorizer.authorize(principal, class))
    }
}

/// Independent bounds for resume history and live subscribers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControlLimits {
    pub retained_events: usize,
    pub max_subscribers: usize,
    pub subscriber_queue: usize,
}

impl Default for ControlLimits {
    fn default() -> Self {
        Self {
            retained_events: 1_024,
            max_subscribers: 64,
            subscriber_queue: 64,
        }
    }
}

/// A point-in-time protocol snapshot retained for resume fallback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapshotRecord {
    pub cursor: EventCursor,
    pub snapshot: SnapshotMessage,
}

/// The complete result of a resume decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResumeDecision {
    /// Every revision after the supplied cursor is still contiguous and retained.
    Events(Vec<EventMessage>),
    /// Identity changed, the cursor is invalid, or required events were compacted.
    Snapshot(Box<SnapshotRecord>),
}

/// Wire output whose shape makes command-result-before-events ordering explicit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResultBeforeEvents {
    pub result: CommandResult,
    pub events: Vec<EventMessage>,
}

impl ResultBeforeEvents {
    #[must_use]
    pub fn into_wire_messages(self) -> Vec<WireMessage> {
        let mut messages = Vec::with_capacity(self.events.len() + 1);
        messages.push(WireMessage::CommandResult(self.result));
        messages.extend(self.events.into_iter().map(WireMessage::Event));
        messages
    }
}

/// Engine-owned records for a newly accepted command.
///
/// `Some(AcceptedOutcome)` means persistence work is required. Replayed
/// acceptances do not produce this value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcceptedOutcome {
    pub idempotency_key: IdempotencyKey,
    pub receipt: CommandReceipt<EngineAcceptance>,
    pub events: Vec<DurableEvent<EngineEvent>>,
}

/// A command result plus optional persistence and subscriber side effects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandSubmission {
    pub output: ResultBeforeEvents,
    pub replayed: bool,
    pub accepted: Option<AcceptedOutcome>,
    pub subscriber_failures: Vec<SubscriberFailure>,
}

impl CommandSubmission {
    #[must_use]
    pub const fn is_accepted(&self) -> bool {
        matches!(&self.output.result, CommandResult::Accepted { .. })
    }
}

/// The result of preparing a control submission without changing live state.
// A prepared submission carries a whole command envelope and its receipt;
// boxing it would only move the allocation from preparation to every caller.
#[allow(clippy::large_enum_variant)]
pub enum PrepareSubmitOutcome<'a, A = Policy> {
    /// The idempotency key already has a durable engine receipt or authorization denial.
    Replayed(CommandSubmission),
    /// A new engine receipt or authorization denial is staged for explicit commit.
    Prepared(PreparedSubmission<'a, A>),
}

impl<'a, A> PrepareSubmitOutcome<'a, A> {
    #[must_use]
    pub fn prepared(self) -> Option<PreparedSubmission<'a, A>> {
        match self {
            Self::Prepared(prepared) => Some(prepared),
            Self::Replayed(_) => None,
        }
    }

    #[must_use]
    pub fn replayed(self) -> Option<CommandSubmission> {
        match self {
            Self::Prepared(_) => None,
            Self::Replayed(submission) => Some(submission),
        }
    }
}

enum PreparedSubmissionKind {
    Engine {
        execution: Box<PreparedEngineExecution>,
        /// The command the engine executes: for undo and redo, the stored
        /// project edit they resolve to rather than the history command.
        command: EngineCommand,
        /// The wire payload that replays this acceptance on a fresh engine:
        /// the resolved edit for undo and redo, which a restored engine with
        /// empty history could not resolve again.
        replay_payload: Option<Box<CommandPayload>>,
    },
    /// A refusal decided before the engine: an authorization denial, or
    /// (never remembered) an edit carrying a hidden title value marker.
    AuthorizationDenial {
        /// False when the key already owns a durable engine receipt, which a
        /// cached denial must never shadow.
        remember: bool,
    },
}

/// An isolated submission that exclusively borrows its control authority.
///
/// Dropping this value aborts the submission without changing the service.
pub struct PreparedSubmission<'a, A = Policy> {
    control: &'a mut ControlService<A>,
    idempotency_key: IdempotencyKey,
    submission: CommandSubmission,
    kind: PreparedSubmissionKind,
}

impl<A: AuthorizationHook> PreparedSubmission<'_, A> {
    /// Returns the prospective metadata. Subscriber failures remain empty until commit.
    #[must_use]
    pub const fn submission(&self) -> &CommandSubmission {
        &self.submission
    }

    /// Returns the prospective command result and durable protocol events.
    #[must_use]
    pub const fn output(&self) -> &ResultBeforeEvents {
        &self.submission.output
    }

    #[must_use]
    pub const fn idempotency_key(&self) -> &IdempotencyKey {
        &self.idempotency_key
    }

    /// Returns the command a durable journal must record so that replaying
    /// it against a freshly restored engine reproduces this acceptance.
    ///
    /// This is `message` itself except for an accepted undo or redo: undo
    /// history is session state and a restored engine starts with none, so
    /// the journal records the exact project edit the history command
    /// resolved to, under the same id, idempotency key, expected revision,
    /// and deadline. Replaying it lands on the same revision, events, and
    /// receipt; only the restored session's history differs, which starts
    /// from the replayed edits instead of the pre-crash stack.
    #[must_use]
    pub fn replay_command(&self, message: &CommandMessage) -> CommandMessage {
        match &self.kind {
            PreparedSubmissionKind::Engine {
                replay_payload: Some(payload),
                ..
            } if self.submission.is_accepted() => CommandMessage {
                payload: payload.as_ref().clone(),
                ..message.clone()
            },
            PreparedSubmissionKind::Engine { .. }
            | PreparedSubmissionKind::AuthorizationDenial { .. } => message.clone(),
        }
    }

    /// Projects the post-commit engine by an exact number of deterministic ticks.
    ///
    /// # Errors
    ///
    /// Returns an engine tick error, or a snapshot error when the requested tick
    /// count does not reach an idle frame boundary.
    pub fn project(&self, ticks: u64) -> Result<EngineSnapshot, ControlError> {
        match &self.kind {
            PreparedSubmissionKind::Engine { execution, .. } => {
                execution.project(ticks).map_err(ControlError::from)
            }
            PreparedSubmissionKind::AuthorizationDenial { .. } => {
                project_engine(&self.control.engine, ticks).map_err(ControlError::from)
            }
        }
    }

    /// Returns `ticks` extended until the staged engine settles: no scene
    /// or title is mid In or Out phase on Program or Preview (GX-011 stage
    /// 5, GX-001) and no accepted work is in flight (a timed transition,
    /// Fade to Black, overlay motion, or title phase; see
    /// [`Engine::work_in_flight`]). These are the frames after which the
    /// command leaves an idle frame boundary: the scenes and titles it
    /// takes to Program or Preview (or off Program) finish their phases, as
    /// a title take realizes its whole In phase, and a command accepted
    /// while an earlier one's transition is still running settles where
    /// that transition ends. A staged engine without Scene or title inputs
    /// prepared on an idle engine needs exactly `ticks`, as does one that
    /// cannot tick or does not settle within [`MAX_SETTLE_TICKS`] more
    /// frames (its projection is then refused as work in flight).
    #[must_use]
    pub fn settle_ticks(&self, ticks: u64) -> u64 {
        let engine = self.staged_or_current();
        if engine.show().scene_inputs().is_empty()
            && engine.show().titles().is_empty()
            && !self.control.engine.work_in_flight()
        {
            return ticks;
        }
        self.settled_projection(ticks).0
    }

    /// Projects the post-commit engine by [`Self::settle_ticks`] of
    /// `ticks`, ticking the projection once: those frames, and the
    /// snapshot there (see [`Self::project`]).
    pub fn project_settled(&self, ticks: u64) -> (u64, Result<EngineSnapshot, ControlError>) {
        let (settled, projected) = self.settled_projection(ticks);
        let snapshot =
            projected.and_then(|projected| projected.snapshot().map_err(EngineError::from));
        (settled, snapshot.map_err(ControlError::from))
    }

    fn staged_or_current(&self) -> &Engine {
        match &self.kind {
            PreparedSubmissionKind::Engine { execution, .. } => execution.staged_engine(),
            PreparedSubmissionKind::AuthorizationDenial { .. } => &self.control.engine,
        }
    }

    /// The staged engine ticked `ticks` frames and then until it settles
    /// (see [`Self::settle_ticks`]), with the frames that took; a tick
    /// error ends it, with `ticks` frames when it ended within them.
    fn settled_projection(&self, ticks: u64) -> (u64, Result<Engine, EngineError>) {
        let mut projected = self.staged_or_current().clone();
        for _ in 0..ticks {
            if let Err(error) = projected.tick() {
                return (ticks, Err(error));
            }
        }
        let mut settled = ticks;
        while settled - ticks < MAX_SETTLE_TICKS
            && (projected.scenes_in_motion()
                || projected.titles_in_motion()
                || projected.work_in_flight())
        {
            if let Err(error) = projected.tick() {
                return (settled, Err(error));
            }
            settled += 1;
        }
        (settled, Ok(projected))
    }

    /// Returns the number of frames needed for the staged overlay channel to
    /// reach its configured take/off target.
    #[must_use]
    pub fn overlay_transition_ticks(&self, channel: OverlayChannelId) -> u32 {
        let engine = match &self.kind {
            PreparedSubmissionKind::Engine { execution, .. } => execution.staged_engine(),
            PreparedSubmissionKind::AuthorizationDenial { .. } => &self.control.engine,
        };
        let overlay = engine.show().desired_switcher().overlay(channel);
        match overlay.transition() {
            SwitcherOverlayTransition::Cut => 1,
            _ => overlay.duration_frames(),
        }
    }

    /// Returns the number of frames needed to take title `input` off air:
    /// its Out phase when it has one (the channel is held that long, then
    /// cut), otherwise the staged transition of the overlay channel that
    /// showed it before this command, or one frame when no channel showed it
    /// (a refusal).
    #[must_use]
    pub fn title_off_air_ticks(&self, input: InputId) -> u32 {
        let channel = self
            .control
            .engine
            .show()
            .desired_switcher()
            .overlay_channels_showing(input)
            .next();
        let Some(channel) = channel else {
            return 1;
        };
        match self.control.engine.title_phase_frames(input, Phase::Out) {
            0 => self.overlay_transition_ticks(channel),
            frames => u32::try_from(frames).unwrap_or(u32::MAX),
        }
    }

    /// Returns the number of frames needed to take title `input` to air on
    /// `channel` and settle: its In phase when it has one (the channel cuts
    /// in and the title animates), otherwise the staged transition of
    /// `channel`.
    #[must_use]
    pub fn title_take_ticks(&self, input: InputId, channel: OverlayChannelId) -> u32 {
        match self.control.engine.title_phase_frames(input, Phase::In) {
            0 => self.overlay_transition_ticks(channel),
            frames => u32::try_from(frames).unwrap_or(u32::MAX),
        }
    }

    /// Returns the number of frames needed to realize a playlist command:
    /// up to and including its target frame (a playlist advance may target
    /// a later frame), plus the rest of any Program transition it started.
    /// A refusal needs one frame.
    #[must_use]
    pub fn playlist_ticks(&self) -> u64 {
        let Some(accepted) = &self.submission.accepted else {
            return 1;
        };
        let Some(acceptance) = accepted.receipt.accepted() else {
            return 1;
        };
        let cursor = self.control.engine.frame_cursor().get();
        let target = acceptance.result.target_frame.get();
        let transition = accepted
            .events
            .iter()
            .find_map(|event| match &event.payload {
                EngineEvent::PlaylistChanged { cue: Some(cue), .. } => {
                    Some(cue.transition.duration_ms)
                }
                _ => None,
            })
            .unwrap_or(0);
        target.saturating_sub(cursor) + transition.max(1)
    }

    /// Returns the number of frames needed to realize a cue command: up to
    /// and including its target frame (an advance may target a later
    /// frame), plus the longest transition its actions started. A refusal
    /// needs one frame.
    #[must_use]
    pub fn cue_ticks(&self) -> u64 {
        let Some(accepted) = &self.submission.accepted else {
            return 1;
        };
        let Some(acceptance) = accepted.receipt.accepted() else {
            return 1;
        };
        let cursor = self.control.engine.frame_cursor().get();
        let target = acceptance.result.target_frame.get();
        let staged = match &self.kind {
            PreparedSubmissionKind::Engine { execution, .. } => execution.staged_engine(),
            PreparedSubmissionKind::AuthorizationDenial { .. } => return 1,
        };
        let mut projected = staged.clone();
        // Project until the realized switcher settles on the desired one,
        // bounded by the longest cue transition.
        let mut extra = 0_u64;
        while extra < u64::from(fm_model::MAX_CUE_TRANSITION_FRAMES) + 1 {
            if projected.frame_cursor().get() > target
                && projected.realized_switcher() == projected.show().desired_switcher()
            {
                break;
            }
            if projected.tick().is_err() {
                break;
            }
            extra += 1;
        }
        extra.max(target.saturating_sub(cursor) + 1)
    }

    /// Atomically installs the staged decision and then applies control side effects.
    ///
    /// # Errors
    ///
    /// Returns an engine infrastructure error. The exclusive service borrow makes
    /// stale engine preparation impossible through the safe control API.
    pub fn commit(self) -> Result<CommandSubmission, ControlError> {
        let Self {
            control,
            idempotency_key,
            mut submission,
            kind,
        } = self;

        match kind {
            PreparedSubmissionKind::Engine {
                execution, command, ..
            } => {
                let buses = |engine: &Engine| {
                    let desired = engine.show().desired_switcher();
                    (desired.program(), desired.preview())
                };
                let buses_before = buses(&control.engine);
                let _ = control.engine.commit_execute(*execution)?;

                if submission.accepted.is_some() {
                    for event in &submission.output.events {
                        control.log.push_back(event.clone());
                    }
                    while control.log.len() > control.limits.retained_events {
                        control.log.pop_front();
                    }
                    control
                        .pending_runtime_actions
                        .push_back(PendingRuntimeAction {
                            revision: control.engine.revision().get(),
                            command,
                            changes_buses: buses(&control.engine) != buses_before,
                        });
                }
                control
                    .input_offline
                    .retain(|input, _| control.engine.show().inputs().contains(input));
                control
                    .network_states
                    .retain(|input, _| control.engine.show().network_stream(*input).is_some());
                control
                    .capture_states
                    .retain(|input, _| control.engine.show().capture_settings(*input).is_some());
                control.system_audio_states.retain(|input, _| {
                    control
                        .engine
                        .show()
                        .system_audio_inputs()
                        .any(|(candidate, _)| candidate == *input)
                });
                control
                    .paged_sources
                    .retain(|input, _| control.engine.show().paged_page(*input).is_some());
                for event in &submission.output.events {
                    if let EventPayload::PagedChanged { status, .. } = &event.payload {
                        control
                            .paged_published
                            .insert(status.input.to_domain(), (**status).clone());
                    }
                }
                control.screen_capture_states.retain(|input, _| {
                    control
                        .engine
                        .show()
                        .screen_capture_inputs()
                        .any(|(candidate, _)| candidate == *input)
                });
                // A disabled LiveLAN forgets its last report (see
                // `refresh_snapshot`).
                if !control.engine.show().live_lan().enabled {
                    control.live_lan_status = fm_protocol::LiveLanStatus::default();
                }
                let transitions_in_flight = control.transitions_in_flight();
                control.snapshot = snapshot_record(
                    &control.engine,
                    &control.identity,
                    &control.input_offline,
                    &control.display_states,
                    &control.network_states,
                    &control.capture_states,
                    &control.system_audio_states,
                    &control.screen_capture_states,
                    &control.live_lan_status,
                    transitions_in_flight,
                );

                let live_events = submission
                    .output
                    .events
                    .iter()
                    .cloned()
                    .map(LiveEvent::Durable)
                    .collect::<Vec<_>>();
                submission.subscriber_failures = control.publish(&live_events);
            }
            PreparedSubmissionKind::AuthorizationDenial { remember } => {
                if remember {
                    control.remember_authorization_denial(
                        idempotency_key,
                        submission.output.result.clone(),
                    );
                }
            }
        }

        Ok(submission)
    }

    /// Consumes this preparation without changing the service.
    pub fn abort(self) {}
}

/// Output of exactly one simulated engine tick.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TickOutcome {
    pub frame: FrameResult,
    pub runtime_events: Vec<RuntimeEventMessage>,
    pub subscriber_failures: Vec<SubscriberFailure>,
}

/// Failure from ticking the control engine or realizing its rendered frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TickWithRealizerError<E> {
    /// The control tick failed before or after frame realization.
    Tick(ControlError),
    /// The frame realization callback failed after the engine advanced.
    Realization(E),
}

impl<E> TickWithRealizerError<E> {
    #[must_use]
    pub const fn tick_error(&self) -> Option<&ControlError> {
        match self {
            Self::Tick(error) => Some(error),
            Self::Realization(_) => None,
        }
    }

    #[must_use]
    pub const fn realization_error(&self) -> Option<&E> {
        match self {
            Self::Tick(_) => None,
            Self::Realization(error) => Some(error),
        }
    }

    #[must_use]
    pub fn into_tick_error(self) -> Option<ControlError> {
        match self {
            Self::Tick(error) => Some(error),
            Self::Realization(_) => None,
        }
    }

    #[must_use]
    pub fn into_realization_error(self) -> Option<E> {
        match self {
            Self::Tick(_) => None,
            Self::Realization(error) => Some(error),
        }
    }
}

impl<E: fmt::Display> fmt::Display for TickWithRealizerError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tick(error) => write!(formatter, "control tick failed: {error}"),
            Self::Realization(error) => write!(formatter, "frame realization failed: {error}"),
        }
    }
}

impl<E: Error + 'static> Error for TickWithRealizerError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Tick(error) => Some(error),
            Self::Realization(error) => Some(error),
        }
    }
}

/// A live subscription item with an explicit durability class.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LiveEvent {
    Durable(EventMessage),
    Runtime(RuntimeEventMessage),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SubscriberId(u64);

impl SubscriberId {
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubscriberFailureReason {
    SlowClient,
    Disconnected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SubscriberFailure {
    pub subscriber: SubscriberId,
    pub reason: SubscriberFailureReason,
}

/// The receiving half of a bounded live-event subscription.
#[derive(Debug)]
pub struct Subscription {
    id: SubscriberId,
    receiver: Receiver<LiveEvent>,
    failure: Arc<Mutex<Option<SubscriberFailureReason>>>,
}

impl Subscription {
    #[must_use]
    pub const fn id(&self) -> SubscriberId {
        self.id
    }

    /// Receives a queued event without blocking.
    ///
    /// # Errors
    ///
    /// Returns `Empty` when no event is ready or `Disconnected` after removal.
    pub fn try_recv(&self) -> Result<LiveEvent, TryRecvError> {
        self.receiver.try_recv()
    }

    #[must_use]
    pub fn failure(&self) -> Option<SubscriberFailureReason> {
        match self.failure.lock() {
            Ok(failure) => *failure,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubscribeError {
    LimitReached,
    IdentifierExhausted,
}

impl fmt::Display for SubscribeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::LimitReached => "subscriber limit reached",
            Self::IdentifierExhausted => "subscriber identifier space exhausted",
        })
    }
}

impl Error for SubscribeError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ControlError {
    Engine(EngineError),
    ServerIdentityMismatch,
    RuntimeGenerationOutOfOrder,
    RuntimeActionMismatch,
    RuntimeSequenceExhausted,
}

impl fmt::Display for ControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Engine(error) => error.fmt(formatter),
            Self::ServerIdentityMismatch => {
                formatter.write_str("runtime server identity does not match the control engine")
            }
            Self::RuntimeGenerationOutOfOrder => {
                formatter.write_str("runtime generation did not advance monotonically")
            }
            Self::RuntimeActionMismatch => {
                formatter.write_str("runtime generation advanced without a pending action")
            }
            Self::RuntimeSequenceExhausted => {
                formatter.write_str("runtime event sequence exhausted")
            }
        }
    }
}

impl Error for ControlError {}

impl From<EngineError> for ControlError {
    fn from(value: EngineError) -> Self {
        Self::Engine(value)
    }
}

/// Capability-neutral operational state for diagnostic adapters.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ControlDiagnostics {
    pub engine: EngineIdentity,
    pub current_revision: u64,
    pub oldest_retained_revision: Option<u64>,
    pub newest_retained_revision: Option<u64>,
    pub subscriber_count: usize,
    pub limits: ControlLimits,
}

struct Subscriber {
    sender: SyncSender<LiveEvent>,
    failure: Arc<Mutex<Option<SubscriberFailureReason>>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingRuntimeAction {
    revision: u64,
    command: EngineCommand,
    /// Whether the command changed the desired Program or Preview.
    changes_buses: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ActiveTransition {
    revision: u64,
    generation: u64,
}

/// A command whose realization waits for the on-air motion it started
/// (Protocol 2.86): a title take's In phase, an off-air's Out phase (which
/// ends with its overlay off), or an overlay channel's timed take or off.
#[derive(Clone, Debug, Eq, PartialEq)]
struct ActiveMotion {
    revision: u64,
    /// Each title the command left playing an In or Out phase, with the
    /// overlay channel it plays on and that phase's animation.
    titles: Vec<(InputId, OverlayChannelId, TitleAir)>,
    /// Each overlay channel the command left in a timed transition, other
    /// than one a title phase of `titles` plays on (the phase ends it).
    channels: Vec<OverlayChannelId>,
    /// Whether the command (a cue, script, or shortcut run) also waits for
    /// the realized switcher to settle on the desired one.
    switcher: bool,
}

/// Single-writer Phase 1 control service.
pub struct ControlService<A = Policy> {
    engine: Engine,
    authorizer: A,
    identity: EngineIdentity,
    limits: ControlLimits,
    authorization_denials: HashMap<IdempotencyKey, CommandResult>,
    authorization_denial_order: VecDeque<IdempotencyKey>,
    log: VecDeque<EventMessage>,
    snapshot: SnapshotRecord,
    subscribers: HashMap<SubscriberId, Subscriber>,
    next_subscriber_id: u64,
    pending_runtime_actions: VecDeque<PendingRuntimeAction>,
    /// Program operations (a timed transition, or a playlist, cue, script,
    /// or shortcut run) realized once the switcher settles, oldest first.
    /// A cue GO, script run, or shortcut fire accepted while a transition
    /// runs on the frame loop settles with it, and each publishes its own
    /// realization then: a client holding its realized buses for the
    /// transition's revision must see that revision complete.
    active_transitions: Vec<ActiveTransition>,
    active_fade_to_black: Option<ActiveTransition>,
    /// Commands whose on-air motion is still playing, oldest first.
    active_motions: Vec<ActiveMotion>,
    runtime_sequence_generation: u64,
    runtime_sequence: u64,
    /// Each media input's transport state on the last published frame.
    media_published: HashMap<InputId, Option<fm_engine::fm_playback::MediaState>>,
    /// End triggers fired since the authority last took them, oldest first
    /// (bounded by [`MAX_PENDING_MEDIA_END_TRIGGERS`]).
    media_end_triggers: Vec<MediaEndTrigger>,
    /// Media list items that ended under Auto Next since the authority
    /// last took them, oldest first (bounded like the end triggers).
    media_list_ends: Vec<MediaListEnd>,
    /// Loudness resets realized by the engine since the audio plane last
    /// took them, oldest first (AU-005).
    loudness_resets: VecDeque<StripDspTarget>,
    /// Each media list's active item, the output frames it had left on
    /// the last frame it played, and whether that was its first observed
    /// frame, so a blending transition's early Auto Next fires once, as the
    /// item crosses its lead or, for an item shorter than the lead, on its
    /// second played frame (IN-006).
    media_list_leads: BTreeMap<InputId, (u32, u64, bool)>,
    /// Inputs whose source is unavailable, and why (IN-026): runtime state
    /// reported by media faults and by the media plane.
    input_offline: BTreeMap<InputId, fm_protocol::InputOfflineReason>,
    /// Each display-output slot's runtime state as the presenter last
    /// reported it (OR-011). Slots it never reported wait for a presenter.
    display_states: BTreeMap<fm_protocol::DisplayOutputSlot, fm_protocol::WireDisplayOutputState>,
    /// The connected displays as the presenter last reported them (OR-011).
    display_inventory: fm_protocol::DisplayInventory,
    /// Each network stream input's receive status as the media plane last
    /// reported it (IN-015).
    network_states: BTreeMap<InputId, fm_protocol::NetworkStreamStatus>,
    /// Each capture input's acquisition status as the media plane last
    /// reported it (IN-001).
    capture_states: BTreeMap<InputId, fm_protocol::CaptureStatus>,
    /// The capture devices as the media plane last enumerated them
    /// (IN-001).
    capture_inventory: fm_protocol::CaptureInventory,
    /// Each system audio input's capture status as the media plane last
    /// reported it (AU-011).
    system_audio_states: BTreeMap<InputId, fm_protocol::SystemAudioStatus>,
    /// Each paged input's source as the media plane last reported it
    /// (IN-014); its page count lives in the engine.
    paged_sources: BTreeMap<InputId, paged::PagedSource>,
    /// Each document input's status as clients last heard it (IN-014): a
    /// page a cue or shortcut moved is published on the next frame.
    paged_published: BTreeMap<InputId, fm_protocol::PagedStatus>,
    /// Each media list item file's length as the media plane last probed
    /// it, by asset (Protocol 2.91).
    media_list_lengths: media_list::MediaListLengths,
    /// Each screen capture input's status as the media plane last reported
    /// it (IN-011).
    screen_capture_states: BTreeMap<InputId, fm_protocol::ScreenCaptureStatus>,
    /// The `LiveLAN` stream's status as the media plane last reported it
    /// (OR-017); clients see it through [`live_lan::wire_status`].
    live_lan_status: fm_protocol::LiveLanStatus,
    /// What a copy from [`ControlService::speculate`] would have published,
    /// in order, held for [`ControlService::adopt`]; `None` on a service
    /// that publishes as it goes.
    held_publications: Option<Vec<LiveEvent>>,
    /// Whether a tick refreshed scoreboard-bound title fields, so a daemon
    /// should fold a checkpoint of the derived state (GX-003).
    scoreboard_dirty: bool,
}

/// How many fired media end triggers wait for the authority at most; older
/// ones are dropped first.
pub const MAX_PENDING_MEDIA_END_TRIGGERS: usize = 64;

/// How many realized loudness resets wait for the audio plane at most;
/// older ones are dropped first.
pub const MAX_PENDING_LOUDNESS_RESETS: usize = 64;

/// The most frames [`PreparedSubmission::settle_ticks`] projects past a
/// command's own ticks waiting for the engine to settle: one hour at 60
/// frames per second, far beyond any transition, phase, or overlay motion.
pub const MAX_SETTLE_TICKS: u64 = 60 * 60 * 60;

/// A media input's end trigger fired on `frame` (IN-003): the authority may
/// feed it to playlist automation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MediaEndTrigger {
    pub input: InputId,
    pub frame: u64,
}

/// A media list input's active `item` ended on `frame` under Auto Next
/// (IN-006): the authority journals a `media_list` `advance` from it, so a
/// replay reaches the same item on the same frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MediaListEnd {
    pub input: InputId,
    pub item: u32,
    pub frame: u64,
}

impl<A: AuthorizationHook> ControlService<A> {
    /// The committed show, for the daemon's native planes (IN-022).
    #[must_use]
    pub const fn show(&self) -> &fm_engine::ShowState {
        self.engine.show()
    }

    #[must_use]
    pub fn new(
        mut engine: Engine,
        authorizer: A,
        engine_id: impl Into<String>,
        log_id: impl Into<String>,
        limits: ControlLimits,
    ) -> Self {
        // Every animation an edit leaves must be carried by its event and
        // by later snapshots' `title_animation_state` records.
        engine.set_title_clip_bound(title_animation::title_clip_fits_wire);
        engine.set_scene_clip_bound(scene_animation::scene_clip_fits_wire);
        let runtime_sequence_generation = engine.runtime_generation().get();
        let identity = EngineIdentity {
            engine_id: engine_id.into(),
            state_epoch: engine.state_epoch().get(),
            log_id: log_id.into(),
        };
        let snapshot = snapshot_record(
            &engine,
            &identity,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &fm_protocol::LiveLanStatus::default(),
            Vec::new(),
        );
        Self {
            engine,
            authorizer,
            identity,
            limits,
            authorization_denials: HashMap::new(),
            authorization_denial_order: VecDeque::with_capacity(limits.retained_events),
            log: VecDeque::with_capacity(limits.retained_events),
            snapshot,
            subscribers: HashMap::new(),
            next_subscriber_id: 1,
            pending_runtime_actions: VecDeque::new(),
            active_transitions: Vec::new(),
            active_fade_to_black: None,
            active_motions: Vec::new(),
            runtime_sequence_generation,
            runtime_sequence: 0,
            media_published: HashMap::new(),
            media_end_triggers: Vec::new(),
            media_list_ends: Vec::new(),
            loudness_resets: VecDeque::new(),
            media_list_leads: BTreeMap::new(),
            input_offline: BTreeMap::new(),
            display_states: BTreeMap::new(),
            display_inventory: fm_protocol::DisplayInventory::default(),
            network_states: BTreeMap::new(),
            capture_states: BTreeMap::new(),
            capture_inventory: fm_protocol::CaptureInventory::default(),
            system_audio_states: BTreeMap::new(),
            paged_sources: BTreeMap::new(),
            paged_published: BTreeMap::new(),
            media_list_lengths: BTreeMap::new(),
            screen_capture_states: BTreeMap::new(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            held_publications: None,
            scoreboard_dirty: false,
        }
    }

    /// A copy of this service that executes commands before they are
    /// durable, for a group commit: the daemon executes a group of commands
    /// on the copy, makes all of their journal records durable at once, and
    /// only then installs the copy with [`Self::adopt`]. Dropping the copy
    /// instead (the group could not be made durable) abandons every command
    /// executed on it without this service ever having seen them.
    ///
    /// The copy holds everything this service holds, its live subscribers
    /// included, but publishes nothing: every durable and runtime event it
    /// would publish is held back until [`Self::adopt`] publishes it, so no
    /// subscriber hears of a command before its record is durable.
    #[must_use]
    pub fn speculate(&self) -> Self
    where
        A: Clone,
    {
        Self {
            engine: self.engine.clone(),
            authorizer: self.authorizer.clone(),
            identity: self.identity.clone(),
            limits: self.limits,
            authorization_denials: self.authorization_denials.clone(),
            authorization_denial_order: self.authorization_denial_order.clone(),
            log: self.log.clone(),
            snapshot: self.snapshot.clone(),
            subscribers: self
                .subscribers
                .iter()
                .map(|(id, subscriber)| {
                    (
                        *id,
                        Subscriber {
                            sender: subscriber.sender.clone(),
                            failure: Arc::clone(&subscriber.failure),
                        },
                    )
                })
                .collect(),
            next_subscriber_id: self.next_subscriber_id,
            pending_runtime_actions: self.pending_runtime_actions.clone(),
            active_transitions: self.active_transitions.clone(),
            active_fade_to_black: self.active_fade_to_black,
            active_motions: self.active_motions.clone(),
            runtime_sequence_generation: self.runtime_sequence_generation,
            runtime_sequence: self.runtime_sequence,
            media_published: self.media_published.clone(),
            media_end_triggers: self.media_end_triggers.clone(),
            media_list_ends: self.media_list_ends.clone(),
            loudness_resets: self.loudness_resets.clone(),
            media_list_leads: self.media_list_leads.clone(),
            input_offline: self.input_offline.clone(),
            display_states: self.display_states.clone(),
            display_inventory: self.display_inventory.clone(),
            network_states: self.network_states.clone(),
            capture_states: self.capture_states.clone(),
            capture_inventory: self.capture_inventory.clone(),
            system_audio_states: self.system_audio_states.clone(),
            paged_sources: self.paged_sources.clone(),
            paged_published: self.paged_published.clone(),
            media_list_lengths: self.media_list_lengths.clone(),
            screen_capture_states: self.screen_capture_states.clone(),
            live_lan_status: self.live_lan_status.clone(),
            held_publications: Some(Vec::new()),
            scoreboard_dirty: self.scoreboard_dirty,
        }
    }

    /// Installs `speculation`, a copy from [`Self::speculate`] that the
    /// commands executed on it left, as this service, then publishes what
    /// the copy held back, in the order it would have been published.
    /// Returns the subscribers that publication failed.
    pub fn adopt(&mut self, mut speculation: Self) -> Vec<SubscriberFailure> {
        let held = speculation.held_publications.take().unwrap_or_default();
        speculation.held_publications = self.held_publications.take();
        *self = speculation;
        self.publish(&held)
    }

    /// Every input whose source is unavailable, and why (IN-026).
    #[must_use]
    pub const fn input_offline(&self) -> &BTreeMap<InputId, fm_protocol::InputOfflineReason> {
        &self.input_offline
    }

    /// Records that input `input`'s source is unavailable for `offline`, or
    /// available again (`None`), as the media plane observes it (IN-026).
    /// A change refreshes the snapshot and returns the published
    /// `input_availability` runtime event; an unchanged state or an input
    /// outside the show returns `None`.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_input_offline(
        &mut self,
        server: &ServerIdentity,
        input: InputId,
        offline: Option<fm_protocol::InputOfflineReason>,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        if server.engine_id != self.identity.engine_id
            || server.state_epoch != self.identity.state_epoch
            || server.log_id != self.identity.log_id
        {
            return Err(ControlError::ServerIdentityMismatch);
        }
        if !self.engine.show().inputs().contains(&input)
            || self.input_offline.get(&input).copied() == offline
        {
            return Ok(None);
        }
        let event = self.availability_event(server, input, offline)?;
        self.refresh_snapshot();
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    fn availability_event(
        &mut self,
        server: &ServerIdentity,
        input: InputId,
        offline: Option<fm_protocol::InputOfflineReason>,
    ) -> Result<RuntimeEventMessage, ControlError> {
        match offline {
            Some(reason) => self.input_offline.insert(input, reason),
            None => self.input_offline.remove(&input),
        };
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::InputAvailability {
                input: WireInputId::from_domain(input),
                offline,
            },
        )
    }

    /// Each display-output slot's runtime state as last reported (OR-011).
    #[must_use]
    pub const fn display_output_states(
        &self,
    ) -> &BTreeMap<fm_protocol::DisplayOutputSlot, fm_protocol::WireDisplayOutputState> {
        &self.display_states
    }

    /// The connected displays as last reported (OR-011).
    #[must_use]
    pub const fn display_inventory(&self) -> &fm_protocol::DisplayInventory {
        &self.display_inventory
    }

    /// Records display-output slot `slot`'s runtime state as the presenter
    /// observes it (OR-011). A change refreshes the snapshot and returns
    /// the published `display_output_status` runtime event; an unchanged
    /// state returns `None`. A state is kept for an unconfigured slot too,
    /// so configuring it later reports the presenter's view at once.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_display_output_status(
        &mut self,
        server: &ServerIdentity,
        slot: fm_protocol::DisplayOutputSlot,
        state: fm_protocol::WireDisplayOutputState,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        if self.display_states.get(&slot) == Some(&state) {
            return Ok(None);
        }
        self.display_states.insert(slot, state.clone());
        self.refresh_snapshot();
        if self.engine.show().display_output(slot).is_none() {
            return Ok(None);
        }
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let event = self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::DisplayOutputStatus(fm_protocol::DisplayOutputStatus {
                slot,
                state,
            }),
        )?;
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    /// Every capture input with its stable key and settings, ascending, for
    /// the media plane that acquires it (IN-001).
    #[must_use]
    pub fn capture_inputs(&self) -> Vec<(InputId, fm_protocol::CaptureInputConfig)> {
        self.engine
            .show()
            .capture_inputs()
            .map(|(input, stable_key, settings)| {
                (
                    input,
                    fm_protocol::CaptureInputConfig {
                        stable_key: stable_key.to_owned(),
                        settings: settings.clone(),
                    },
                )
            })
            .collect()
    }

    /// Capture input `input`'s acquisition status as last reported
    /// (IN-001), or `None` when nothing reported on it (or it is not a
    /// capture input).
    #[must_use]
    pub fn capture_status(&self, input: InputId) -> Option<&fm_protocol::CaptureStatus> {
        self.capture_states.get(&input)
    }

    /// Records capture input `input`'s acquisition status as the media
    /// plane observes it (IN-001), bounded for the wire (see
    /// [`fm_protocol::wire_capture_status`]). A change refreshes the
    /// snapshot and returns the published `capture_status` runtime event;
    /// an unchanged status, or an input that is not a capture input,
    /// returns `None`. The latest status is kept per input until the input
    /// is removed.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_capture_status(
        &mut self,
        server: &ServerIdentity,
        input: InputId,
        status: &fm_protocol::CaptureStatus,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        let status = fm_protocol::wire_capture_status(status);
        if self.engine.show().capture_settings(input).is_none()
            || self.capture_states.get(&input) == Some(&status)
        {
            return Ok(None);
        }
        self.capture_states.insert(input, status.clone());
        self.refresh_snapshot();
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let event = self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::CaptureStatus {
                input: WireInputId::from_domain(input),
                status: Box::new(status),
            },
        )?;
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    /// Every system audio input with its device, ascending, for the media
    /// plane that captures it (AU-011).
    #[must_use]
    pub fn system_audio_inputs(&self) -> Vec<(InputId, fm_protocol::SystemAudioConfig)> {
        self.engine
            .show()
            .system_audio_inputs()
            .map(|(input, config)| (input, config.clone()))
            .collect()
    }

    /// System audio input `input`'s capture status as last reported
    /// (AU-011), or `None` when nothing reported on it.
    #[must_use]
    pub fn system_audio_status(&self, input: InputId) -> Option<&fm_protocol::SystemAudioStatus> {
        self.system_audio_states.get(&input)
    }

    /// Records system audio input `input`'s capture status as the media
    /// plane observes it (AU-011), its error bounded to one wire line. A
    /// change refreshes the snapshot and returns the published
    /// `system_audio_status` runtime event; an unchanged status, or an
    /// input that is not a system audio input, returns `None`.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_system_audio_status(
        &mut self,
        server: &ServerIdentity,
        input: InputId,
        status: &fm_protocol::SystemAudioStatus,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        let status = system_audio::wire_status(status);
        if !self
            .engine
            .show()
            .system_audio_inputs()
            .any(|(candidate, _)| candidate == input)
            || self.system_audio_states.get(&input) == Some(&status)
        {
            return Ok(None);
        }
        self.system_audio_states.insert(input, status.clone());
        self.refresh_snapshot();
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let event = self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::SystemAudioStatus {
                input: WireInputId::from_domain(input),
                status: Box::new(status),
            },
        )?;
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    /// The `LiveLAN` configuration the media plane realizes (OR-017), its PIN
    /// included.
    #[must_use]
    pub fn live_lan(&self) -> &fm_protocol::LiveLanConfig {
        self.engine.show().live_lan()
    }

    /// What the show records for replay (OR-012).
    #[must_use]
    pub fn replay_settings(&self) -> &fm_protocol::ReplaySettings {
        self.engine.show().replay()
    }

    /// Feeds replay synthetically or from the media plane (see
    /// [`Engine::set_replay_feed`]).
    pub fn set_replay_feed(&mut self, feed: fm_engine::EngineReplayFeed) {
        self.engine.set_replay_feed(feed);
    }

    /// How replay is fed (OR-012).
    #[must_use]
    pub const fn replay_feed(&self) -> fm_engine::EngineReplayFeed {
        self.engine.replay_feed()
    }

    /// Sets the storage root replay uses when the show names none (see
    /// [`Engine::set_replay_default_root`]).
    pub fn set_replay_default_root(&mut self, root: std::path::PathBuf) {
        self.engine.set_replay_default_root(root);
    }

    /// The storage root replay records into (OR-012).
    #[must_use]
    pub fn replay_root(&self) -> &std::path::Path {
        self.engine.replay_root()
    }

    /// Records the free bytes on the replay storage root, as the media
    /// plane samples them (OR-014).
    pub fn set_replay_storage_free(&mut self, free: Option<u64>) {
        self.engine.set_replay_storage_free(free);
    }

    /// Records the replay root drive's SMART status, as the media plane
    /// samples it (OR-014, 2.139).
    pub fn set_replay_storage_smart(&mut self, smart: Option<fm_engine::EngineReplaySmartStatus>) {
        self.engine.set_replay_storage_smart(smart);
    }

    /// Reports one recorded replay frame (see [`Engine::replay_observe`]).
    pub fn replay_observe(&mut self, input: InputId, frame: u64, stream_frame: u64) -> bool {
        self.engine.replay_observe(input, frame, stream_frame)
    }

    /// Catalogs a finished replay segment file (see
    /// [`Engine::replay_segment_closed`]).
    #[allow(clippy::too_many_arguments)]
    pub fn replay_segment_closed(
        &mut self,
        input: InputId,
        recorder_index: u64,
        path: std::path::PathBuf,
        first_frame: u64,
        first_stream_frame: u64,
        frames: u64,
        bytes: u64,
    ) -> bool {
        self.engine.replay_segment_closed(
            input,
            recorder_index,
            path,
            first_frame,
            first_stream_frame,
            frames,
            bytes,
        )
    }

    /// Takes the replay segment files to delete (see
    /// [`Engine::take_replay_pruned`]).
    pub fn take_replay_pruned(&mut self) -> Vec<std::path::PathBuf> {
        self.engine.take_replay_pruned()
    }

    /// A counter that moves whenever the replay status may have changed.
    #[must_use]
    pub const fn replay_generation(&self) -> u64 {
        self.engine.replay_generation()
    }

    /// The replay status as clients see it (OR-012).
    #[must_use]
    pub fn replay_status(
        &self,
        server: &ServerIdentity,
        sequence: u64,
        request_id: Option<String>,
    ) -> fm_protocol::ReplayStatusMessage {
        replay::status_message(self.engine.replay_status(), server, sequence, request_id)
    }

    /// The up-to-eight-angle view of Replay input `input` at its current
    /// position, or `None` when nothing is cued on it (OR-014).
    #[must_use]
    pub fn replay_multiview(&self, input: InputId) -> Option<fm_engine::EngineReplayMultiview> {
        self.engine.replay_multiview(input)
    }

    /// One audio target's plugin chain and the daemon's installed plugins
    /// (2.129, AU-006).
    #[must_use]
    pub fn audio_plugin_status(
        &self,
        authority: &fm_protocol::ServerIdentity,
        request: &fm_protocol::AudioPluginStatusRequest,
    ) -> fm_protocol::AudioPluginStatusMessage {
        audio_mixer::plugin_status(&self.engine, authority, request)
    }

    /// Replaces the audio plugin identifiers this daemon can install, as a
    /// scanned plugin catalog reports them (AU-006).
    pub fn set_installed_audio_plugins(&mut self, plugins: Vec<String>) {
        self.engine.set_installed_audio_plugins(plugins);
    }

    /// Every realized Program change since the engine started (OR-015),
    /// oldest first.
    #[must_use]
    pub fn as_run(&self) -> &[fm_engine::EngineAsRunEntry] {
        self.engine.as_run()
    }

    /// Moves whenever any audio plugin chain changed (AU-006).
    #[must_use]
    pub const fn audio_plugin_generation(&self) -> u64 {
        self.engine.audio_plugin_generation()
    }

    /// A counter that moves whenever the reel status may have changed
    /// (OR-013).
    #[must_use]
    pub const fn reel_generation(&self) -> u64 {
        self.engine.reel_generation()
    }

    /// The highlight reel export jobs as the media plane sees them (OR-013).
    #[must_use]
    pub fn reel_exports(&self) -> Vec<fm_engine::EngineReelExportStatus> {
        self.engine.reel_status().exports
    }

    /// Resolves up to `max_frames` further output frames of export `job`
    /// (see [`Engine::reel_export_chunk`], OR-013).
    ///
    /// # Errors
    ///
    /// The engine's refusal of a chunk.
    pub fn reel_export_chunk(
        &mut self,
        job: u64,
        max_frames: u64,
    ) -> Result<fm_engine::EngineReelChunk, fm_engine::EngineReelError> {
        self.engine.reel_export_chunk(job, max_frames)
    }

    /// Reports that the media plane wrote export `job`'s file, `bytes` long
    /// (see [`Engine::reel_export_finished`], OR-013).
    ///
    /// # Errors
    ///
    /// The engine's refusal of the report.
    pub fn reel_export_finished(
        &mut self,
        job: u64,
        bytes: u64,
    ) -> Result<(), fm_engine::EngineReelError> {
        self.engine.reel_export_finished(job, bytes)
    }

    /// Reports that the media plane could not write export `job`'s file
    /// (see [`Engine::reel_export_failed`], OR-013).
    ///
    /// # Errors
    ///
    /// The engine's refusal of the report.
    pub fn reel_export_failed(
        &mut self,
        job: u64,
        reason: impl Into<String>,
    ) -> Result<(), fm_engine::EngineReelError> {
        self.engine.reel_export_failed(job, reason)
    }

    /// The highlight reels and their export jobs as clients see them
    /// (OR-013).
    #[must_use]
    pub fn reel_status(
        &self,
        server: &ServerIdentity,
        sequence: u64,
        request_id: Option<String>,
    ) -> fm_protocol::ReelStatusMessage {
        reel::status_message(
            self.engine.reel_status(),
            self.engine.show().reels(),
            server,
            sequence,
            request_id,
        )
    }

    /// The show's own health alert rule settings, in rule order (RC-015,
    /// Protocol 2.112); a rule without one uses its default.
    #[must_use]
    pub fn alert_rules(&self) -> &[fm_protocol::AlertRuleSetting] {
        self.engine.show().alert_rules()
    }

    /// The `LiveLAN` status as clients see it (OR-017).
    #[must_use]
    pub fn live_lan_status(&self) -> fm_protocol::LiveLanStatus {
        live_lan::wire_status(self.engine.show(), &self.live_lan_status)
    }

    /// Records the `LiveLAN` stream's status as the media plane observes it
    /// (OR-017). A change of what clients see refreshes the snapshot and
    /// returns the published `live_lan_status` runtime event; an unchanged
    /// view returns `None`.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_live_lan_status(
        &mut self,
        server: &ServerIdentity,
        status: &fm_protocol::LiveLanStatus,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        let before = self.live_lan_status();
        self.live_lan_status = status.clone();
        let after = self.live_lan_status();
        if before == after {
            return Ok(None);
        }
        self.refresh_snapshot();
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let event = self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::LiveLanStatus(after),
        )?;
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    /// Every screen capture input with its configuration, ascending, for
    /// the media plane that captures it (IN-011).
    #[must_use]
    pub fn screen_capture_inputs(&self) -> Vec<(InputId, fm_protocol::ScreenCaptureConfig)> {
        self.engine
            .show()
            .screen_capture_inputs()
            .map(|(input, config)| (input, config.clone()))
            .collect()
    }

    /// Screen capture input `input`'s status as last reported (IN-011), or
    /// `None` when nothing reported on it.
    #[must_use]
    pub fn screen_capture_status(
        &self,
        input: InputId,
    ) -> Option<&fm_protocol::ScreenCaptureStatus> {
        self.screen_capture_states.get(&input)
    }

    /// Records screen capture input `input`'s status as the media plane
    /// observes it (IN-011), its error bounded to one wire line. A change
    /// refreshes the snapshot and returns the published
    /// `screen_capture_status` runtime event; an unchanged status, or an
    /// input that is not a screen capture input, returns `None`.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_screen_capture_status(
        &mut self,
        server: &ServerIdentity,
        input: InputId,
        status: &fm_protocol::ScreenCaptureStatus,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        let status = screen_capture::wire_status(status);
        if !self
            .engine
            .show()
            .screen_capture_inputs()
            .any(|(candidate, _)| candidate == input)
            || self.screen_capture_states.get(&input) == Some(&status)
        {
            return Ok(None);
        }
        self.screen_capture_states.insert(input, status.clone());
        self.refresh_snapshot();
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let event = self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::ScreenCaptureStatus {
                input: WireInputId::from_domain(input),
                status: Box::new(status),
            },
        )?;
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    /// The capture devices as last enumerated (IN-001); empty, without a
    /// backend, until the media plane reports.
    #[must_use]
    pub const fn capture_inventory(&self) -> &fm_protocol::CaptureInventory {
        &self.capture_inventory
    }

    /// Records the capture devices as the media plane enumerates them
    /// (IN-001), bounded to what one wire line carries (see
    /// [`fm_protocol::fit_capture_inventory`]). A change returns the
    /// published `capture_devices` runtime event; an unchanged inventory
    /// returns `None`.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_capture_inventory(
        &mut self,
        server: &ServerIdentity,
        inventory: &fm_protocol::CaptureInventory,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        let inventory = fm_protocol::fit_capture_inventory(inventory);
        if self.capture_inventory == inventory {
            return Ok(None);
        }
        self.capture_inventory = inventory.clone();
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let event = self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::CaptureDevices(inventory),
        )?;
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    /// Every network stream input's configuration, URL credentials
    /// included, for the media plane that receives it (IN-015). Never put
    /// these on the wire or in logs unredacted.
    #[must_use]
    pub fn network_stream_configs(
        &self,
    ) -> Vec<(InputId, fm_types::network_stream::NetworkStreamConfig)> {
        self.engine
            .show()
            .network_streams()
            .map(|(input, config)| (input, config.clone()))
            .collect()
    }

    /// Each network stream input's receive status as last reported
    /// (IN-015).
    #[must_use]
    pub const fn network_stream_states(
        &self,
    ) -> &BTreeMap<InputId, fm_protocol::NetworkStreamStatus> {
        &self.network_states
    }

    /// Records network stream input `input`'s receive status as the media
    /// plane observes it (IN-015). A change refreshes the snapshot and
    /// returns the published `network_stream_status` runtime event; an
    /// unchanged status, or an input that is not a network stream, returns
    /// `None`. The status's error text must already be redacted.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_network_stream_status(
        &mut self,
        server: &ServerIdentity,
        input: InputId,
        status: fm_protocol::NetworkStreamStatus,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        if self.engine.show().network_stream(input).is_none()
            || self.network_states.get(&input) == Some(&status)
        {
            return Ok(None);
        }
        self.network_states.insert(input, status.clone());
        self.refresh_snapshot();
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let event = self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::NetworkStreamStatus {
                input: WireInputId::from_domain(input),
                status: Box::new(status),
            },
        )?;
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    /// Records the connected displays as the presenter enumerates them
    /// (OR-011). A change returns the published `display_inventory` runtime
    /// event; an unchanged inventory returns `None`.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch, an inventory the wire cannot
    /// carry, or an exhausted runtime sequence.
    pub fn set_display_inventory(
        &mut self,
        server: &ServerIdentity,
        inventory: fm_protocol::DisplayInventory,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        if self.display_inventory == inventory {
            return Ok(None);
        }
        self.display_inventory = inventory.clone();
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let event = self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::DisplayInventory(inventory),
        )?;
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    fn check_server(&self, server: &ServerIdentity) -> Result<(), ControlError> {
        if server.engine_id != self.identity.engine_id
            || server.state_epoch != self.identity.state_epoch
            || server.log_id != self.identity.log_id
        {
            return Err(ControlError::ServerIdentityMismatch);
        }
        Ok(())
    }

    /// Takes the media end triggers fired since the last call, oldest first.
    pub fn take_media_end_triggers(&mut self) -> Vec<MediaEndTrigger> {
        std::mem::take(&mut self.media_end_triggers)
    }

    /// Takes the media list items that ended under Auto Next since the last
    /// call, oldest first (IN-006).
    pub fn take_media_list_ends(&mut self) -> Vec<MediaListEnd> {
        std::mem::take(&mut self.media_list_ends)
    }

    /// Returns the `media_state` records a session writes after
    /// [`Self::animation_preset_states`], last of a snapshot's follow-on
    /// records: one per media input in ascending input order, exactly as many
    /// as the snapshot announces (Protocol 2.37).
    #[must_use]
    pub fn media_states(&self) -> Vec<fm_protocol::MediaStateMessage> {
        media::media_states(&self.engine)
    }

    /// Returns the `still_state` records a session writes after
    /// [`Self::script_states`]-ordered follow-on records, last of a
    /// snapshot's: one per image or slideshow input in ascending input
    /// order, exactly as many as the snapshot announces (IN-008, IN-009).
    #[must_use]
    pub fn still_states(&self) -> Vec<fm_protocol::StillStateMessage> {
        still::still_states(&self.engine)
    }

    /// Answers a slideshow listing request (IN-009).
    #[must_use]
    pub fn slideshow_slides(
        &self,
        request: &fm_protocol::SlideshowSlidesRequest,
    ) -> fm_protocol::SlideshowSlidesMessage {
        still::slideshow_slides(&self.engine, request)
    }

    /// The asset URI of zero-based slide `index` of slideshow `input`, if
    /// it lists one (IN-009).
    #[must_use]
    pub fn slideshow_slide(&self, input: fm_types::InputId, index: u32) -> Option<String> {
        still::slideshow_slide(&self.engine, input, index)
    }

    /// Installs the pictures the server found in a folder slideshow's
    /// folder (see [`Engine::set_slideshow_listing`]). Runtime state; the
    /// next frame reports the change.
    ///
    /// # Errors
    ///
    /// Refuses an input that is not a folder slideshow.
    pub fn set_slideshow_listing(
        &mut self,
        input: InputId,
        listing: Vec<fm_engine::EngineSlide>,
    ) -> Result<(), fm_engine::EngineSlideshowError> {
        self.engine.set_slideshow_listing(input, listing)
    }

    /// The pictures slideshow input `input` lists now (see
    /// [`Engine::slideshow_listing`]).
    #[must_use]
    pub fn slideshow_listing(&self, input: InputId) -> &[fm_engine::EngineSlide] {
        self.engine.slideshow_listing(input)
    }

    /// A slideshow input's settings, page, label, and listing generation.
    #[must_use]
    pub fn slideshow_status(&self, input: InputId) -> Option<fm_engine::EngineSlideshowStatus> {
        self.engine.slideshow_status(input)
    }

    /// Every slideshow input's status, ascending by input.
    #[must_use]
    pub fn slideshow_statuses(&self) -> Vec<fm_engine::EngineSlideshowStatus> {
        self.engine.slideshow_statuses()
    }

    /// What slideshow input `input` showed on the last realized frame
    /// (see [`Engine::slideshow_shown`]); the monitor and native renderers
    /// draw it.
    #[must_use]
    pub fn slideshow_shown(
        &self,
        input: InputId,
    ) -> Option<(
        Option<fm_engine::EngineSlideView>,
        Option<fm_engine::EngineSlideView>,
        u16,
    )> {
        self.engine.slideshow_shown(input)
    }

    /// Whether any slideshow changes on the next frame absent commands
    /// (see [`Engine::slideshows_advancing`]).
    #[must_use]
    pub fn slideshows_advancing(&self) -> bool {
        self.engine.slideshows_advancing()
    }
    /// Returns the `paged_state` records a session writes after
    /// [`Self::media_states`]: one per paged input in ascending input
    /// order, exactly as many as the snapshot announces (IN-014).
    #[must_use]
    pub fn paged_states(&self) -> Vec<fm_protocol::PagedStateMessage> {
        paged::paged_states(&self.engine, &self.paged_sources)
    }

    /// Paged input `input`'s wire status (IN-014), or `None` when it is not
    /// a paged input.
    #[must_use]
    pub fn paged_status(&self, input: InputId) -> Option<fm_protocol::PagedStatus> {
        paged::wire_status(&self.engine, &self.paged_sources, input)
    }

    /// Every document input with its asset URI, ascending, for the media
    /// plane that reads them (IN-014).
    #[must_use]
    pub fn document_inputs(&self) -> Vec<(InputId, String)> {
        self.engine
            .show()
            .document_inputs()
            .map(|(input, uri)| (input, uri.to_owned()))
            .collect()
    }

    /// Records paged input `input`'s source as the media plane observes it
    /// (IN-014): its page count goes to the engine (navigation resolves
    /// against it), its state, title, and message to clients. A change
    /// refreshes the snapshot and returns the published `paged` runtime
    /// event; an unchanged report, or an input that is not paged, returns
    /// `None`.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_paged_source(
        &mut self,
        server: &ServerIdentity,
        input: InputId,
        report: &PagedSourceReport,
    ) -> Result<Option<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        let Some(before) = self.paged_status(input) else {
            return Ok(None);
        };
        self.engine.set_paged_count(input, report.count);
        self.paged_sources
            .insert(input, paged::PagedSource::from_report(report));
        let Some(status) = self.paged_status(input) else {
            return Ok(None);
        };
        self.paged_published.insert(input, status.clone());
        if status == before {
            return Ok(None);
        }
        self.refresh_snapshot();
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let event = self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::Paged {
                status: Box::new(status),
            },
        )?;
        let _ = self.publish(&[LiveEvent::Runtime(event.clone())]);
        Ok(Some(event))
    }

    /// Media input `input`'s projected status (see
    /// [`Engine::media_status`]).
    #[must_use]
    pub fn media_status(&self, input: InputId) -> Option<fm_engine::EngineMediaStatus> {
        self.engine.media_status(input)
    }

    /// Every media input's projected status, ascending by input.
    #[must_use]
    pub fn media_statuses(&self) -> Vec<fm_engine::EngineMediaStatus> {
        self.engine.media_statuses()
    }

    /// Whether any media transport changes on the next frame (see
    /// [`Engine::media_advancing`]).
    #[must_use]
    pub fn media_advancing(&self) -> bool {
        self.engine.media_advancing()
    }

    /// Opens or closes a media input's source (see
    /// [`Engine::set_media_source`]).
    ///
    /// # Errors
    ///
    /// Returns the engine's refusal.
    pub fn set_media_source(
        &mut self,
        input: InputId,
        source: Option<fm_engine::EngineMediaSource>,
    ) -> Result<(), fm_engine::EngineMediaError> {
        self.engine.set_media_source(input, source)
    }

    /// Input `input`'s lifecycle: category, colour label, pause, and close
    /// (IN-026).
    #[must_use]
    pub fn input_lifecycle(&self, input: InputId) -> fm_model::InputLifecycle {
        self.engine.show().input_lifecycle(input)
    }

    /// Input health counts for statistics (RC-015): total inputs, offline
    /// inputs (closed, or a media source that is not open), and failed
    /// inputs (a latched media fault).
    #[must_use]
    pub fn input_health(&self) -> (u64, u64, u64) {
        let show = self.engine.show();
        let total = u64::try_from(show.inputs().len()).unwrap_or(u64::MAX);
        let mut offline = 0_u64;
        let mut failed = 0_u64;
        for &input in show.inputs() {
            if let Some(status) = self.engine.media_status(input) {
                if status.fault.is_some() {
                    failed = failed.saturating_add(1);
                }
                if !status.available {
                    offline = offline.saturating_add(1);
                }
            } else if show.input_lifecycle(input).closed {
                offline = offline.saturating_add(1);
            }
        }
        (total, offline.min(total), failed.min(total))
    }

    /// The engine's current model of scene `scene` (layers and animation,
    /// as live scene layer and animation edits left them).
    #[must_use]
    pub fn scene_model(&self, scene: fm_types::SceneId) -> Option<Arc<fm_model::Scene>> {
        self.engine
            .show()
            .scene(scene)
            .map(|shown| Arc::clone(&shown.scene))
    }

    /// The asset media input `input` plays now (a media list's active
    /// item's file, IN-006); `None` for an input that is not a media input.
    #[must_use]
    pub fn media_asset(&self, input: InputId) -> Option<&str> {
        match self.engine.show().input_source(input) {
            Some(fm_model::InputSourceSpec::Media { asset_uri }) => Some(asset_uri),
            _ => None,
        }
    }

    /// Media input `input`'s playback settings as the show holds them (a
    /// media list's active item's marks as its trim, IN-006).
    #[must_use]
    pub fn media_settings(&self, input: InputId) -> Option<fm_model::MediaPlaybackSettings> {
        self.engine.show().media_settings(input).copied()
    }

    /// Whether media input `input` plays from an open source (see
    /// [`Engine::media_source_open`]).
    #[must_use]
    pub fn media_source_open(&self, input: InputId) -> bool {
        self.engine.media_source_open(input)
    }

    /// Reports an external source's growth or completion (see
    /// [`Engine::update_media_source`]).
    ///
    /// # Errors
    ///
    /// Returns the engine's refusal.
    pub fn update_media_source(
        &mut self,
        input: InputId,
        frames: u64,
        complete: bool,
    ) -> Result<(), fm_engine::EngineMediaError> {
        self.engine.update_media_source(input, frames, complete)
    }

    /// Faults a media input (see [`Engine::set_media_fault`]).
    ///
    /// # Errors
    ///
    /// Returns the engine's refusal.
    pub fn set_media_fault(
        &mut self,
        input: InputId,
        fault: fm_engine::EngineMediaFault,
    ) -> Result<(), fm_engine::EngineMediaError> {
        self.engine.set_media_fault(input, fault)
    }

    #[must_use]
    pub const fn identity(&self) -> &EngineIdentity {
        &self.identity
    }

    #[must_use]
    pub const fn snapshot(&self) -> &SnapshotRecord {
        &self.snapshot
    }

    /// The fields each title input's template hides from browser clients
    /// (Protocol 2.90), ascending by input; titles hiding nothing are left
    /// out. A Web session is never sent these fields.
    #[must_use]
    pub fn title_hidden_fields(&self) -> Vec<(WireInputId, Vec<WireTitleFieldId>)> {
        self.engine
            .show()
            .titles()
            .iter()
            .filter_map(|(input, title)| {
                let hidden: Vec<WireTitleFieldId> = title
                    .fields
                    .definitions()
                    .iter()
                    .filter(|definition| !definition.exposed)
                    .map(|definition| WireTitleFieldId::new(definition.id.get()))
                    .collect();
                (!hidden.is_empty()).then(|| (WireInputId::from_domain(*input), hidden))
            })
            .collect()
    }

    /// The title text and number actions a client's live fire would run
    /// now, with the input each one's target resolves to (GX-006, Protocol
    /// 2.104; see [`cue::fire_title_writes`]): what a Web session's fire is
    /// checked against before it executes.
    #[must_use]
    pub fn fire_title_writes(
        &self,
        payload: &CommandPayload,
    ) -> Vec<(fm_protocol::WireCueAction, Option<WireInputId>)> {
        cue::fire_title_writes(&self.engine, payload)
    }

    /// Every title input's animation phase and timeline at the engine's
    /// frame cursor (Protocol 2.90 `title_phases`), ascending by input.
    #[must_use]
    pub fn title_phases(&self) -> fm_protocol::TitlePhasesMessage {
        fm_protocol::TitlePhasesMessage {
            frame: self.frame_cursor(),
            titles: title_states(&self.engine)
                .into_iter()
                .map(|state| fm_protocol::TitlePhaseStatus {
                    input: state.input,
                    phase: state.phase,
                    phase_frame: state.phase_frame,
                    phase_frames: state.phase_frames,
                    timeline: state.timeline,
                })
                .collect(),
        }
    }

    /// Whether title `input` is on air in either the desired or realized
    /// switcher (GX-005 preview status).
    #[must_use]
    pub fn title_preview_on_air(&self, input: InputId) -> bool {
        self.engine
            .show()
            .desired_switcher()
            .on_air_usage(input)
            .is_some()
            || self
                .engine
                .realized_switcher()
                .on_air_usage(input)
                .is_some()
    }

    /// Returns one `title_state` per title in [`Self::snapshot`]'s title
    /// order, at the current revision.
    ///
    /// A session writes these immediately after a snapshot, before any event,
    /// so a client completes every title summary the snapshot announced.
    #[must_use]
    pub fn title_states(&self) -> Vec<TitleStateMessage> {
        title_states(&self.engine)
    }

    /// Compiles the engine's current per-input and program grades.
    ///
    /// # Errors
    ///
    /// Returns [`fm_engine::GradeCompileError`] for a grade outside its
    /// bounds, which accepted edits never produce.
    pub fn compiled_grades(
        &self,
    ) -> Result<fm_engine::CompiledProjectGrades, fm_engine::GradeCompileError> {
        self.engine.show().compiled_grades()
    }

    /// Returns the `grade_state` records a session writes after
    /// [`Self::snapshot`]'s title states and playlist state, exactly as many
    /// as the snapshot announces.
    #[must_use]
    pub fn grade_states(&self) -> Vec<GradeStateMessage> {
        grade::grade_states(&self.engine)
    }

    /// Returns the `animation_preset_state` records a session writes after
    /// [`Self::scene_layout_states`], last of a snapshot's follow-on
    /// records: exactly as many as the snapshot announces, in library order
    /// (Protocol 2.34).
    #[must_use]
    pub fn animation_preset_states(&self) -> Vec<fm_protocol::AnimationPresetStateMessage> {
        animation_preset::animation_preset_states(&self.engine)
    }

    /// The template of title input `input`, when it was restored with one.
    #[must_use]
    pub fn title_template(&self, input: InputId) -> Option<&fm_engine::EngineTitleTemplate> {
        self.engine.show().title(input)?.template.as_ref()
    }

    /// Every distinct title template the engine holds (one per shared key,
    /// the stored template URI), as renderers must draw them now.
    #[must_use]
    pub fn title_templates(&self) -> Vec<fm_engine::EngineTitleTemplate> {
        let mut templates: Vec<fm_engine::EngineTitleTemplate> = Vec::new();
        for title in self.engine.show().titles().values() {
            if let Some(template) = &title.template
                && !templates.iter().any(|known| known.key == template.key)
            {
                templates.push(template.clone());
            }
        }
        templates
    }

    /// Returns the `title_animation_state` records a session writes after
    /// [`Self::grade_states`]: one per title [`Self::snapshot`] announces, in
    /// the same order.
    #[must_use]
    pub fn title_animation_states(&self) -> Vec<TitleAnimationStateMessage> {
        title_animation::title_animation_states(&self.engine)
    }

    /// Returns the `title_layout_state` records a session writes after
    /// [`Self::title_animation_states`]: one per title [`Self::snapshot`]
    /// announces, in the same order (Protocol 2.30).
    #[must_use]
    pub fn title_layout_states(&self) -> Vec<fm_protocol::TitleLayoutStateMessage> {
        title_layout::title_layout_states(&self.engine)
    }

    /// Returns the `scene_animation_state` records a session writes after
    /// [`Self::title_layout_states`]: one per Scene input [`Self::snapshot`]
    /// announces in its `scenes` list, in the same order (Protocol 2.31).
    #[must_use]
    pub fn scene_animation_states(&self) -> Vec<fm_protocol::SceneAnimationStateMessage> {
        scene_animation::scene_animation_states(&self.engine)
    }

    /// Returns the `scene_layout_state` records a session writes after
    /// [`Self::scene_animation_states`]: one per scene [`Self::snapshot`]
    /// announces in its `layout_scenes` list, in the same order (Protocol
    /// 2.31; every project scene since 2.35).
    #[must_use]
    pub fn scene_layout_states(&self) -> Vec<fm_protocol::SceneLayoutStateMessage> {
        scene_animation::scene_layout_states(&self.engine)
    }

    /// The scene Scene input `input` shows, when it is one.
    #[must_use]
    pub fn scene_input(&self, input: InputId) -> Option<&fm_engine::EngineScene> {
        self.engine.show().scene_input(input)
    }

    /// Every Scene input whose scene is mid In or Out phase (or holding the
    /// end of an Out phase) at the frame cursor, with its pose.
    #[must_use]
    pub fn scenes_on_air(&self) -> Vec<fm_engine::EngineSceneAir> {
        self.engine.scenes_on_air()
    }

    /// The pose Scene input `input` shows at the frame cursor.
    #[must_use]
    pub fn scene_pose(&self, input: InputId) -> fm_model::fm_animation::ClipState {
        self.engine.scene_pose(input)
    }

    /// Whether some scene is still mid In or Out phase at the frame cursor.
    #[must_use]
    pub fn scenes_in_motion(&self) -> bool {
        self.engine.scenes_in_motion()
    }

    /// Every title input shown on Program, an overlay channel, or Preview
    /// at the frame cursor, with the frame its timeline started (GX-001).
    #[must_use]
    pub fn titles_shown(&self) -> Vec<fm_engine::EngineTitleShown> {
        self.engine.titles_shown()
    }

    /// Where each shown title input's timeline started (GX-001), as a
    /// project persists it.
    #[must_use]
    pub fn title_timelines(
        &self,
    ) -> std::collections::BTreeMap<fm_types::InputId, fm_model::TitleTimeline> {
        self.engine.title_timelines()
    }

    /// Returns the `playlist_state` a session writes after [`Self::snapshot`]
    /// (and its title states) when the snapshot announces one
    /// ([`SnapshotMessage::playlist_follows`]), at the current revision and
    /// frame cursor.
    #[must_use]
    pub fn playlist_state(&self) -> Option<PlaylistStateMessage> {
        playlist::playlist_state(&self.engine)
    }

    /// Every title a title take put on an overlay channel, as the frame
    /// cursor shows it absent new commands: its channel, phase, and pose.
    #[must_use]
    pub fn titles_on_air(&self) -> Vec<fm_engine::EngineTitleAir> {
        self.engine.titles_on_air()
    }

    /// Returns the engine's next unrendered frame number (its frame cursor).
    #[must_use]
    pub const fn frame_cursor(&self) -> u64 {
        self.engine.frame_cursor().get()
    }

    /// Returns the engine's next deterministic frame deadline without ticking.
    ///
    /// # Errors
    ///
    /// Returns an engine pacing error when the next deadline is not representable.
    pub fn next_frame_deadline(&self) -> Result<fm_clock::ClockTime, ControlError> {
        self.engine.next_frame_deadline().map_err(Into::into)
    }

    /// Returns the `cue_list_state` records a session writes after
    /// [`Self::snapshot`] (and its media states), one per cue list in
    /// project order (Protocol 2.50).
    #[must_use]
    pub fn cue_list_states(&self) -> Vec<fm_protocol::CueListStateMessage> {
        cue::cue_list_states(&self.engine)
    }

    /// Returns the `script_state` records a session writes after
    /// [`Self::cue_list_states`], one per project script in project order
    /// (Protocol 2.58).
    #[must_use]
    pub fn script_states(&self) -> Vec<fm_protocol::ScriptStateMessage> {
        script::script_states(&self.engine)
    }

    /// Returns the `shortcut_state` records a session writes after
    /// [`Self::script_states`], one per user shortcut in project order
    /// (Protocol 2.72).
    #[must_use]
    pub fn shortcut_states(&self) -> Vec<fm_protocol::ShortcutStateMessage> {
        shortcut::shortcut_states(&self.engine)
    }

    /// Returns the `media_list_state` records a session writes after
    /// [`Self::still_states`], one per media list input ascending by input
    /// (IN-006).
    #[must_use]
    pub fn media_list_states(&self) -> Vec<fm_protocol::MediaListStateMessage> {
        media_list::media_list_states(&self.engine, &self.media_list_lengths)
    }

    /// The engine's current revision.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.engine.revision().get()
    }

    /// Every media list item's asset URI, once each, for the media plane
    /// that probes their lengths (Protocol 2.91).
    #[must_use]
    pub fn media_list_assets(&self) -> std::collections::BTreeSet<String> {
        media_list::item_assets(&self.engine)
    }

    /// Records every media list item file's length as the media plane
    /// probed it, by asset (Protocol 2.91), replacing the previous report:
    /// an asset absent from `lengths` is unknown. Each list whose status
    /// changed refreshes the snapshot and publishes a `media_list` runtime
    /// event, which this returns; an unchanged report publishes nothing.
    ///
    /// # Errors
    ///
    /// Returns a server identity mismatch or an exhausted runtime sequence.
    pub fn set_media_list_lengths(
        &mut self,
        server: &ServerIdentity,
        lengths: media_list::MediaListLengths,
    ) -> Result<Vec<RuntimeEventMessage>, ControlError> {
        self.check_server(server)?;
        if lengths == self.media_list_lengths {
            return Ok(Vec::new());
        }
        let before = media_list::wire_statuses(&self.engine, &self.media_list_lengths);
        self.media_list_lengths = lengths;
        let after = media_list::wire_statuses(&self.engine, &self.media_list_lengths);
        let changed: Vec<_> = after
            .into_iter()
            .filter(|(input, status)| before.get(input) != Some(status))
            .map(|(_, status)| status)
            .collect();
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        self.refresh_snapshot();
        let revision = self.engine.revision().get();
        let generation = self.engine.runtime_generation().get();
        let mut events = Vec::with_capacity(changed.len());
        for status in changed {
            events.push(self.runtime_event(
                server,
                revision,
                generation,
                RuntimeLifecycleEvent::MediaList {
                    status: Box::new(status),
                },
            )?);
        }
        let live: Vec<_> = events.iter().cloned().map(LiveEvent::Runtime).collect();
        let _ = self.publish(&live);
        Ok(events)
    }

    /// The `audio_strip_dsp_state` records that complete a snapshot: one
    /// per input whose strip DSP chain is not the default, ascending
    /// (Protocol 2.75).
    #[must_use]
    pub fn strip_dsp_states(&self) -> Vec<fm_protocol::AudioStripDspStateMessage> {
        audio_mixer::strip_dsp_states(&self.engine)
    }

    /// The `audio_strip_send_state` records that complete a snapshot: one
    /// per input whose aux sends carry a level or tap beyond the plain
    /// enable mask, ascending (Protocol 2.130, AU-002).
    #[must_use]
    pub fn strip_send_states(&self) -> Vec<fm_protocol::AudioStripSendStateMessage> {
        audio_mixer::strip_send_states(&self.engine)
    }

    /// The loudness resets the engine realized since the audio plane last
    /// took them, oldest first (AU-005). The simulated plane restarts those
    /// meters before its next rendered frame.
    #[must_use]
    pub fn take_loudness_resets(&mut self) -> Vec<StripDspTarget> {
        Vec::from(core::mem::take(&mut self.loudness_resets))
    }

    /// The Program frame the engine's realized switcher shows at the frame
    /// cursor: its primary and secondary inputs and the transition mix
    /// across this frame's interval (SW-004). The simulated audio plane
    /// renders the interval from it.
    #[must_use]
    pub fn realized_program_frame(&self) -> fm_switcher::ProgramFrame {
        self.engine.main_program_frame()
    }

    /// The engine's realized switcher state at the current frame boundary,
    /// before any consumer observes it through a refreshed snapshot.
    #[must_use]
    pub const fn realized_switcher(&self) -> &fm_switcher::SwitcherState {
        self.engine.realized_switcher()
    }

    /// The logical outputs' routing for the current realized show state
    /// (SW-012/IN-023); the simulated audio plane renders their maps.
    #[must_use]
    pub fn realized_logical_outputs(&self) -> fm_switcher::OutputRoutingFrame {
        self.engine.realized_logical_outputs()
    }

    /// The secondary-mix frame most recently advanced (IN-023).
    #[must_use]
    pub const fn realized_mix_frame(&self) -> &fm_switcher::MixBankFrame {
        self.engine.secondary_mix_frame()
    }

    /// Returns the only `(list, frame)` a `cue_advance` is accepted for, or
    /// `None` while no cue waits (see [`Engine::cue_advance_frame`]).
    #[must_use]
    pub fn cue_advance_frame(&self) -> Option<(u64, u64)> {
        self.engine.cue_advance_frame()
    }

    /// Returns the only frame a `playlist_advance` is accepted for, or
    /// `None` while no playlist boundary is pending.
    #[must_use]
    pub fn playlist_advance_frame(&self) -> Option<u64> {
        self.engine.playlist_advance_frame()
    }

    /// Projects the next deterministic frame without advancing authority state.
    ///
    /// This is intended for bounded media preparation that must complete before
    /// the authoritative tick is realized.
    ///
    /// # Errors
    ///
    /// Returns an engine tick error when the projected frame cannot advance.
    pub fn project_next_frame(&self) -> Result<FrameResult, ControlError> {
        self.engine.clone().tick().map_err(Into::into)
    }

    /// Whether accepted work is still being realized frame by frame: the
    /// current engine could not be captured at an idle frame boundary (see
    /// [`Self::idle_engine_snapshot`]).
    #[must_use]
    pub fn work_in_flight(&self) -> bool {
        !self.pending_runtime_actions.is_empty()
            || !self.active_transitions.is_empty()
            || self.active_fade_to_black.is_some()
            || !self.active_motions.is_empty()
            || self.engine.work_in_flight()
    }

    /// Captures the current engine only when it is at an idle frame boundary.
    ///
    /// # Errors
    ///
    /// Returns [`SnapshotError::WorkInFlight`] while an engine action or
    /// transition is pending, including an unpublished control realization.
    pub fn idle_engine_snapshot(&self) -> Result<EngineSnapshot, SnapshotError> {
        if !self.pending_runtime_actions.is_empty()
            || !self.active_transitions.is_empty()
            || self.active_fade_to_black.is_some()
            || !self.active_motions.is_empty()
        {
            return Err(SnapshotError::WorkInFlight);
        }
        self.engine.snapshot()
    }

    #[must_use]
    pub fn diagnostics(&self) -> ControlDiagnostics {
        ControlDiagnostics {
            engine: self.identity.clone(),
            current_revision: self.engine.revision().get(),
            oldest_retained_revision: self.log.front().map(|event| event.cursor.revision),
            newest_retained_revision: self.log.back().map(|event| event.cursor.revision),
            subscriber_count: self.subscribers.len(),
            limits: self.limits,
        }
    }

    /// The live production clock registry (SW-013).
    #[must_use]
    pub const fn production_clock_registry(&self) -> &fm_clock::production::ProductionClocks {
        self.engine.production_clock_registry()
    }

    /// Every project production clock's reading at `wall` (SW-013).
    #[must_use]
    pub fn production_clock_statuses(
        &self,
        wall: fm_clock::production::UtcInstant,
    ) -> Vec<fm_protocol::ProductionClockStatus> {
        let at = fm_clock::production::TimeReading::new(self.engine.clock_time(), wall);
        self.engine
            .production_clock_readings(at)
            .into_iter()
            .map(wire_clock_status)
            .collect()
    }

    /// Applies one client production-clock operation at `wall` and returns
    /// the clock's reading afterwards (SW-013).
    ///
    /// # Errors
    ///
    /// Returns the engine's refusal text for an unknown clock, an invalid
    /// value, or a command the clock's kind does not accept; nothing
    /// changes then.
    pub fn control_production_clock(
        &mut self,
        wall: fm_clock::production::UtcInstant,
        name: &str,
        operation: fm_protocol::ClockControlOperation,
    ) -> Result<fm_protocol::ProductionClockStatus, String> {
        use fm_clock::production::{ClockCommand, ClockValue};
        let value = |nanos: i64| ClockValue::from_nanos(nanos).map_err(|error| error.to_string());
        let command = match operation {
            fm_protocol::ClockControlOperation::Start => ClockCommand::Start,
            fm_protocol::ClockControlOperation::Pause => ClockCommand::Pause,
            fm_protocol::ClockControlOperation::Reset => ClockCommand::Reset,
            fm_protocol::ClockControlOperation::SetValue(nanos) => {
                ClockCommand::SetValue(value(nanos)?)
            }
            fm_protocol::ClockControlOperation::Adjust(nanos) => {
                ClockCommand::Adjust(value(nanos)?)
            }
            fm_protocol::ClockControlOperation::SetPreset(nanos) => {
                ClockCommand::SetPreset(value(nanos)?)
            }
        };
        self.engine
            .control_production_clock(name, command)
            .map_err(|error| error.to_string())?;
        let at = fm_clock::production::TimeReading::new(self.engine.clock_time(), wall);
        self.engine
            .production_clock_readings(at)
            .into_iter()
            .find(|reading| reading.name.as_str() == name)
            .map(wire_clock_status)
            .ok_or_else(|| format!("clock `{name}` has no reading"))
    }

    /// Creates a bounded live-event subscription.
    ///
    /// # Errors
    ///
    /// Returns an error when the configured subscriber limit or identifier
    /// space is exhausted.
    pub fn subscribe(&mut self) -> Result<Subscription, SubscribeError> {
        if self.subscribers.len() >= self.limits.max_subscribers {
            return Err(SubscribeError::LimitReached);
        }
        let id = SubscriberId(self.next_subscriber_id);
        self.next_subscriber_id = self
            .next_subscriber_id
            .checked_add(1)
            .ok_or(SubscribeError::IdentifierExhausted)?;
        let (sender, receiver) = sync_channel(self.limits.subscriber_queue);
        let failure = Arc::new(Mutex::new(None));
        self.subscribers.insert(
            id,
            Subscriber {
                sender,
                failure: Arc::clone(&failure),
            },
        );
        Ok(Subscription {
            id,
            receiver,
            failure,
        })
    }

    /// Removes a live subscription and returns whether it was present.
    pub fn unsubscribe(&mut self, subscriber: SubscriberId) -> bool {
        self.subscribers.remove(&subscriber).is_some()
    }

    /// Returns retained events only when identity and every following revision match.
    #[must_use]
    pub fn resume(&self, cursor: &EventCursor) -> ResumeDecision {
        let current_revision = self.engine.revision().get();
        if cursor.engine != self.identity || cursor.revision > current_revision {
            return ResumeDecision::Snapshot(Box::new(self.snapshot.clone()));
        }
        if cursor.revision == current_revision {
            return ResumeDecision::Events(Vec::new());
        }

        let events: Vec<_> = self
            .log
            .iter()
            .filter(|event| event.cursor.revision > cursor.revision)
            .cloned()
            .collect();
        let mut expected = cursor.revision.checked_add(1);
        let contiguous = !events.is_empty()
            && events.iter().all(|event| {
                let matches = expected == Some(event.cursor.revision);
                expected = event.cursor.revision.checked_add(1);
                matches
            })
            && events.last().map(|event| event.cursor.revision) == Some(current_revision);
        if contiguous {
            ResumeDecision::Events(events)
        } else {
            ResumeDecision::Snapshot(Box::new(self.snapshot.clone()))
        }
    }

    /// Returns every command class a principal must hold for `payload` to be
    /// authorized against the current engine state, exactly as
    /// [`Self::prepare_submit`] authorizes it.
    ///
    /// A transport session that scopes a connection to a narrower role than
    /// the principal executing in this service must authorize these classes,
    /// not only the payload's own class: undo and redo resolve to the edit at
    /// the top of the history stack, and a script run or cue GO to the
    /// actions it will perform, which only the engine knows.
    #[must_use]
    pub fn required_classes(&self, payload: &CommandPayload) -> RequiredClasses {
        RequiredClasses::resolve(
            &self.engine,
            payload,
            history_target(&self.engine, payload).as_ref(),
        )
    }

    /// Prepares an authorized protocol command without changing live control state.
    ///
    /// A cached target-free authorization denial is replayed first. Otherwise,
    /// authorization sees only the target-free command class and runs before
    /// conversion and detailed validation. Engine execution remains the
    /// authority for other idempotency, deadline, revision, and domain behavior.
    ///
    /// # Errors
    ///
    /// Returns an engine infrastructure error. Command rejections and authorization
    /// denials are staged as normal [`CommandResult::Rejected`] values.
    #[allow(clippy::too_many_lines)] // one staged path per command family
    pub fn prepare_submit<'a>(
        &'a mut self,
        principal: &Principal,
        message: CommandMessage,
        now_millis: u64,
    ) -> Result<PrepareSubmitOutcome<'a, A>, ControlError> {
        let idempotency_key = IdempotencyKey::new(message.idempotency_key.clone());
        if let Some(result) = self.authorization_denials.get(&idempotency_key) {
            return Ok(PrepareSubmitOutcome::Replayed(CommandSubmission {
                output: ResultBeforeEvents {
                    result: result.clone(),
                    events: Vec::new(),
                },
                replayed: true,
                accepted: None,
                subscriber_failures: Vec::new(),
            }));
        }

        let history_target = history_target(&self.engine, &message.payload);
        let authorization =
            RequiredClasses::resolve(&self.engine, &message.payload, history_target.as_ref())
                .authorize(&self.authorizer, principal);
        if let Err(denial) = authorization {
            // A cached denial must never shadow a durable engine receipt.
            let remember = self.engine.receipt(&idempotency_key).is_none();
            let result = CommandResult::Rejected {
                id: message.id,
                code: RejectionCode::PermissionDenied.as_str().to_owned(),
                message: denial.to_string(),
                fields: Vec::new(),
                current_revision: self.engine.revision().get(),
                retryable: false,
                reason: Some(fm_command::RefusalReason::PermissionDenied),
            };
            return Ok(PrepareSubmitOutcome::Prepared(PreparedSubmission {
                control: self,
                idempotency_key,
                kind: PreparedSubmissionKind::AuthorizationDenial { remember },
                submission: CommandSubmission {
                    output: ResultBeforeEvents {
                        result,
                        events: Vec::new(),
                    },
                    replayed: false,
                    accepted: None,
                    subscriber_failures: Vec::new(),
                },
            }));
        }

        // A hidden title value marker (Protocol 2.104, GX-006) stands for a
        // stored value only in a Web session's edit, which the daemon
        // resolves before submitting it; any that reaches the authority
        // names no value and is refused, never stored.
        if carries_hidden_title_value(&message.payload) {
            let result = CommandResult::Rejected {
                id: message.id,
                code: RejectionCode::InvalidCommand.as_str().to_owned(),
                message: "a hidden title value marker names no stored hidden value".to_owned(),
                fields: Vec::new(),
                current_revision: self.engine.revision().get(),
                retryable: false,
                reason: None,
            };
            return Ok(PrepareSubmitOutcome::Prepared(PreparedSubmission {
                control: self,
                idempotency_key,
                kind: PreparedSubmissionKind::AuthorizationDenial { remember: false },
                submission: CommandSubmission {
                    output: ResultBeforeEvents {
                        result,
                        events: Vec::new(),
                    },
                    replayed: false,
                    accepted: None,
                    subscriber_failures: Vec::new(),
                },
            }));
        }

        // A fire's dynamic targets are bound here, on the show it is
        // prepared on, and the bound payload is what executes and what the
        // journal records (RC-004).
        let bound = cue::bind_fire_targets(&self.engine, &message.payload);
        let command = match bound.as_ref().unwrap_or(&message.payload) {
            CommandPayload::SetNetworkStream {
                input,
                url,
                settings,
                stream_id,
                stream_key,
                passphrase,
            } => network_stream::engine_command(
                self.engine.show(),
                *input,
                &network_stream::StreamEdit {
                    url: url.as_ref(),
                    settings,
                    stream_id: stream_id.as_deref(),
                    stream_key,
                    passphrase,
                },
            ),
            CommandPayload::SetCaptureSettings { input, settings } => {
                capture::engine_command(*input, settings)
            }
            payload => stream_target::engine_command(self.engine.show(), payload)
                .or_else(|| live_lan::engine_command(self.engine.show(), payload))
                .unwrap_or_else(|| engine_command(payload)),
        };
        let replay_payload = history_target
            .as_ref()
            .and_then(wire_edit_payload)
            .or(bound)
            .map(Box::new);
        let executed = history_target.unwrap_or_else(|| command.clone());
        match self
            .engine
            .prepare_execute(message.domain_envelope(command), now_millis)?
        {
            EnginePrepareOutcome::Replayed(outcome) => {
                Ok(PrepareSubmitOutcome::Replayed(engine_submission(
                    &self.identity,
                    idempotency_key,
                    &self.engine,
                    &self.paged_sources,
                    &self.media_list_lengths,
                    &outcome,
                )))
            }
            EnginePrepareOutcome::Prepared(execution) => {
                let submission = engine_submission(
                    &self.identity,
                    idempotency_key.clone(),
                    execution.staged_engine(),
                    &self.paged_sources,
                    &self.media_list_lengths,
                    execution.outcome(),
                );
                Ok(PrepareSubmitOutcome::Prepared(PreparedSubmission {
                    control: self,
                    idempotency_key,
                    submission,
                    kind: PreparedSubmissionKind::Engine {
                        execution,
                        command: executed,
                        replay_payload,
                    },
                }))
            }
        }
    }

    /// Authorizes, prepares, and immediately commits a protocol command.
    ///
    /// # Errors
    ///
    /// Returns an engine infrastructure error. Command rejections are normal
    /// [`CommandResult::Rejected`] values.
    pub fn submit(
        &mut self,
        principal: &Principal,
        message: CommandMessage,
        now_millis: u64,
    ) -> Result<CommandSubmission, ControlError> {
        match self.prepare_submit(principal, message, now_millis)? {
            PrepareSubmitOutcome::Replayed(submission) => Ok(submission),
            PrepareSubmitOutcome::Prepared(prepared) => prepared.commit(),
        }
    }

    fn remember_authorization_denial(
        &mut self,
        idempotency_key: IdempotencyKey,
        result: CommandResult,
    ) {
        if self.limits.retained_events == 0 {
            return;
        }
        while self.authorization_denials.len() >= self.limits.retained_events {
            let Some(expired) = self.authorization_denial_order.pop_front() else {
                break;
            };
            self.authorization_denials.remove(&expired);
        }
        self.authorization_denial_order
            .push_back(idempotency_key.clone());
        self.authorization_denials.insert(idempotency_key, result);
    }

    /// Advances exactly one frame at the engine's deterministic simulated deadline.
    ///
    /// # Errors
    ///
    /// Returns an engine tick error without advancing an additional frame.
    pub fn tick(&mut self, server: &ServerIdentity) -> Result<TickOutcome, ControlError> {
        match self.tick_with_realizer(server, |_| Ok::<(), Infallible>(())) {
            Ok(outcome) => Ok(outcome),
            Err(TickWithRealizerError::Tick(error)) => Err(error),
            Err(TickWithRealizerError::Realization(error)) => match error {},
        }
    }

    /// Advances one shutdown-only frame without publishing a runtime-realized
    /// event for media that was deliberately not rendered.
    ///
    /// This exists only to settle already accepted work to an idle checkpoint
    /// after the process has committed to exit.
    ///
    /// # Errors
    ///
    /// Returns an engine tick error without advancing an additional frame.
    pub fn tick_for_shutdown(
        &mut self,
        server: &ServerIdentity,
    ) -> Result<TickOutcome, ControlError> {
        match self.tick_with_realizer_inner(server, |_, _| Ok::<(), Infallible>(()), false) {
            Ok(outcome) => Ok(outcome),
            Err(TickWithRealizerError::Tick(error)) => Err(error),
            Err(TickWithRealizerError::Realization(error)) => match error {},
        }
    }

    /// Reports and clears whether a tick refreshed scoreboard-bound fields
    /// since the last call, so a daemon can fold a project checkpoint.
    pub fn take_scoreboard_dirty(&mut self) -> bool {
        std::mem::take(&mut self.scoreboard_dirty)
    }

    /// Advances one engine frame, realizes it, then publishes its control effects.
    ///
    /// The realizer receives the exact [`FrameResult`] produced by the engine.
    /// Pending runtime actions, realized lifecycle events, snapshots, and live
    /// subscribers are updated only after the callback succeeds.
    ///
    /// # Errors
    ///
    /// Returns [`TickWithRealizerError::Tick`] for a control tick failure. If the
    /// callback fails, returns [`TickWithRealizerError::Realization`] without
    /// publishing or changing control-side realization state. The engine has
    /// already advanced in that case, so the failed frame cannot be retried;
    /// callers must treat realization failure as fatal to the tick loop.
    pub fn tick_with_realizer<E>(
        &mut self,
        server: &ServerIdentity,
        realizer: impl FnOnce(&FrameResult) -> Result<(), E>,
    ) -> Result<TickOutcome, TickWithRealizerError<E>> {
        self.tick_with_realizer_inner(server, |frame, _| realizer(frame), true)
    }

    /// [`Self::tick_with_realizer`] that also lends the realizer the live
    /// control state after the engine has ticked, before the snapshot and
    /// runtime realization pass update. A realizer that needs the current
    /// realized switcher, overlay state, or display-output configuration can
    /// read it here without waiting a frame.
    ///
    /// # Errors
    ///
    /// Returns the same tick and realization failures as
    /// [`Self::tick_with_realizer`].
    pub fn tick_with_realizer_state<E>(
        &mut self,
        server: &ServerIdentity,
        realizer: impl FnOnce(&FrameResult, &Self) -> Result<(), E>,
    ) -> Result<TickOutcome, TickWithRealizerError<E>> {
        self.tick_with_realizer_inner(server, realizer, true)
    }

    /// Queues the end triggers fired on `frame` for the playlist and, when
    /// publishing, returns its `media` runtime events.
    fn observe_media_frames(
        &mut self,
        server: &ServerIdentity,
        frame: &FrameResult,
        generation: u64,
        publish: bool,
    ) -> Result<Vec<RuntimeEventMessage>, ControlError> {
        for media_frame in &frame.media {
            let fired = media_frame.tick.as_ref().is_some_and(|tick| {
                tick.events.iter().any(|event| {
                    matches!(event, fm_engine::fm_playback::MediaEvent::EndTrigger { .. })
                })
            });
            if fired {
                if self.media_end_triggers.len() == MAX_PENDING_MEDIA_END_TRIGGERS {
                    self.media_end_triggers.remove(0);
                }
                self.media_end_triggers.push(MediaEndTrigger {
                    input: media_frame.input,
                    frame: frame.frame.get(),
                });
            }
            if media_list::item_done(&self.engine, media_frame, &mut self.media_list_leads)
                && let Some(list) = self.engine.show().media_list(media_frame.input)
                && list.options.auto_next
            {
                if self.media_list_ends.len() == MAX_PENDING_MEDIA_END_TRIGGERS {
                    self.media_list_ends.remove(0);
                }
                self.media_list_ends.push(MediaListEnd {
                    input: media_frame.input,
                    item: list.active,
                    frame: frame.frame.get(),
                });
            }
        }
        let mut events = Vec::new();
        if !publish {
            return Ok(events);
        }
        // A media fault takes its input offline; a source that plays again
        // brings it back (IN-026).
        for media_frame in &frame.media {
            let offline = match (media_frame.faulted, &media_frame.tick) {
                (Some(fault), _) => Some(Some(input_lifecycle::media_offline_reason(fault))),
                (None, Some(_)) if self.input_offline.contains_key(&media_frame.input) => {
                    Some(None)
                }
                _ => None,
            };
            if let Some(offline) = offline
                && self.input_offline.get(&media_frame.input).copied() != offline
            {
                events.push(self.availability_event(server, media_frame.input, offline)?);
            }
        }
        // A slideshow reports a change of slide, count, or listing.
        let revision_now = self.engine.revision().get();
        for slideshow in frame
            .slideshows
            .iter()
            .filter(|slideshow| slideshow.changed)
        {
            let event = RuntimeLifecycleEvent::SlideshowPage {
                input: WireInputId::from_domain(slideshow.input),
                status: Box::new(still::frame_status(slideshow)),
            };
            events.push(self.runtime_event(server, revision_now, generation, event)?);
        }
        // A document page a cue or shortcut moved (IN-014); a direct step
        // or a source report was already announced.
        self.paged_published
            .retain(|input, _| self.engine.show().paged_page(*input).is_some());
        let documents: Vec<InputId> = self.engine.show().paged_inputs().keys().copied().collect();
        for input in documents {
            let Some(status) = self.paged_status(input) else {
                continue;
            };
            let previous = self.paged_published.insert(input, status.clone());
            if previous.is_some_and(|previous| previous != status) {
                let event = RuntimeLifecycleEvent::Paged {
                    status: Box::new(status),
                };
                events.push(self.runtime_event(server, revision_now, generation, event)?);
            }
        }
        let frames_per_second = u64::from(self.engine.frame_rate().numerator())
            .div_ceil(u64::from(self.engine.frame_rate().denominator()));
        let revision = self.engine.revision().get();
        for media_frame in &frame.media {
            let state = media_frame.tick.as_ref().map(|tick| tick.state);
            let previous = self
                .media_published
                .insert(media_frame.input, state)
                .flatten();
            if !media::publishes(media_frame, previous, frame.frame.get(), frames_per_second) {
                continue;
            }
            let event = RuntimeLifecycleEvent::Media {
                frame: frame.frame.get(),
                events: media::wire_media_events(media_frame),
                status: Box::new(media::runtime_status(&self.engine, media_frame.input)),
            };
            events.push(self.runtime_event(server, revision, generation, event)?);
        }
        Ok(events)
    }

    /// Rebuilds the cached snapshot from the engine and runtime state.
    fn refresh_snapshot(&mut self) {
        // A disabled LiveLAN forgets its last report, so enabling it again
        // never shows the previous run's status before the media plane
        // reports.
        if !self.engine.show().live_lan().enabled {
            self.live_lan_status = fm_protocol::LiveLanStatus::default();
        }
        let transitions_in_flight = self.transitions_in_flight();
        self.snapshot = snapshot_record(
            &self.engine,
            &self.identity,
            &self.input_offline,
            &self.display_states,
            &self.network_states,
            &self.capture_states,
            &self.system_audio_states,
            &self.screen_capture_states,
            &self.live_lan_status,
            transitions_in_flight,
        );
    }

    /// The revisions of the timed Program operations accepted but not yet
    /// realized, ascending (Protocol 2.94): those running on the frame loop
    /// and those the engine has not applied yet. A command realized on
    /// their frames does not complete them, so a client subscribing now
    /// holds its realized buses until each publishes its own realization.
    fn transitions_in_flight(&self) -> Vec<u64> {
        let mut revisions = self
            .active_transitions
            .iter()
            .map(|transition| transition.revision)
            .chain(
                self.pending_runtime_actions
                    .iter()
                    .filter(|pending| is_program_transition(&pending.command))
                    .map(|pending| pending.revision),
            )
            .collect::<Vec<_>>();
        revisions.sort_unstable();
        revisions.dedup();
        // Running ones settle together; past the wire's list bound the
        // newest are left out.
        revisions.truncate(fm_protocol::MAX_LIST_ITEMS);
        revisions
    }

    #[allow(clippy::too_many_lines)] // one tick step per runtime concern
    fn tick_with_realizer_inner<E>(
        &mut self,
        server: &ServerIdentity,
        realizer: impl FnOnce(&FrameResult, &Self) -> Result<(), E>,
        publish_runtime_realization: bool,
    ) -> Result<TickOutcome, TickWithRealizerError<E>> {
        if server.engine_id != self.identity.engine_id
            || server.state_epoch != self.identity.state_epoch
            || server.log_id != self.identity.log_id
        {
            return Err(TickWithRealizerError::Tick(
                ControlError::ServerIdentityMismatch,
            ));
        }

        let previous_generation = self.engine.runtime_generation().get();
        let frame = self
            .engine
            .tick()
            .map_err(ControlError::from)
            .map_err(TickWithRealizerError::Tick)?;
        realizer(&frame, self).map_err(TickWithRealizerError::Realization)?;
        // A loudness reset the engine realized restarts a meter on the next
        // frame the audio plane renders (AU-005).
        for update in &frame.audio_mixer_updates {
            if let EngineAudioMixerUpdate::LoudnessReset { target } = update {
                if self.loudness_resets.len() == MAX_PENDING_LOUDNESS_RESETS {
                    self.loudness_resets.pop_front();
                }
                self.loudness_resets.push_back(*target);
            }
        }
        let current_generation = frame.runtime_generation.get();
        let applied_actions = current_generation
            .checked_sub(previous_generation)
            .ok_or(ControlError::RuntimeGenerationOutOfOrder)
            .map_err(TickWithRealizerError::Tick)?;
        let mut runtime_events = Vec::new();
        for offset in 1..=applied_actions {
            let pending = self
                .pending_runtime_actions
                .pop_front()
                .ok_or(ControlError::RuntimeActionMismatch)
                .map_err(TickWithRealizerError::Tick)?;
            let generation = previous_generation
                .checked_add(offset)
                .ok_or(ControlError::RuntimeGenerationOutOfOrder)
                .map_err(TickWithRealizerError::Tick)?;
            let motion = usize::try_from(offset - 1)
                .ok()
                .and_then(|index| self.engine.action_motions().get(index))
                .cloned()
                .unwrap_or_default();
            runtime_events.extend(
                self.realize_pending(
                    server,
                    &pending,
                    &motion,
                    generation,
                    publish_runtime_realization,
                )
                .map_err(TickWithRealizerError::Tick)?,
            );
        }

        let completions = self.take_completed_switcher_operations();
        if publish_runtime_realization {
            for operation in completions {
                runtime_events.push(
                    self.runtime_realized(
                        server,
                        operation.revision,
                        current_generation,
                        "switcher",
                    )
                    .map_err(TickWithRealizerError::Tick)?,
                );
            }
        }
        runtime_events.extend(
            self.end_motions(server, current_generation, publish_runtime_realization)
                .map_err(TickWithRealizerError::Tick)?,
        );

        runtime_events.extend(
            self.observe_media_frames(
                server,
                &frame,
                current_generation,
                publish_runtime_realization,
            )
            .map_err(TickWithRealizerError::Tick)?,
        );
        if publish_runtime_realization {
            let revision_now = self.engine.revision().get();
            for expiry in &frame.scoreboard_expiries {
                let clock = match expiry.clock {
                    EngineScoreboardClock::Game => fm_protocol::ScoreboardExpiredClock::Game,
                    EngineScoreboardClock::Shot => fm_protocol::ScoreboardExpiredClock::Shot,
                };
                let event = RuntimeLifecycleEvent::ScoreboardExpired {
                    input: WireInputId::from_domain(expiry.input),
                    clock,
                    frame: expiry.frame,
                };
                runtime_events.push(
                    self.runtime_event(server, revision_now, current_generation, event)
                        .map_err(TickWithRealizerError::Tick)?,
                );
            }
        }

        if !frame.scoreboard_field_updates.is_empty() || !frame.scoreboard_expiries.is_empty() {
            self.scoreboard_dirty = true;
        }
        self.refresh_snapshot();
        let live_events = runtime_events
            .iter()
            .cloned()
            .map(LiveEvent::Runtime)
            .collect::<Vec<_>>();
        let subscriber_failures = self.publish(&live_events);
        Ok(TickOutcome {
            frame,
            runtime_events,
            subscriber_failures,
        })
    }

    /// Whether title `input` still plays the In or Out phase `air`: the
    /// engine drops a title on its Out phase's last frame, when it also
    /// cuts its overlay off, and holds it once its In phase has played.
    fn title_in_motion(&self, input: InputId, air: TitleAir) -> bool {
        self.engine.titles_on_air().iter().any(|title| {
            title.input == input && title.air == air && title.frame.phase != TitleAirPhase::Hold
        })
    }

    /// The on-air motion `pending` started and is still playing after this
    /// tick (`motion` is what its action changed), if its realization waits
    /// for it.
    fn motion_started(
        &self,
        pending: &PendingRuntimeAction,
        motion: &EngineActionMotion,
    ) -> Option<ActiveMotion> {
        let on_air = self.engine.titles_on_air();
        let titles: Vec<_> = motion
            .titles
            .iter()
            .filter_map(|(input, air)| {
                let air = (*air)?;
                on_air
                    .iter()
                    .find(|title| {
                        title.input == *input
                            && title.air == air
                            && title.frame.phase != TitleAirPhase::Hold
                    })
                    .map(|title| (*input, title.channel, air))
            })
            .collect();
        let channels: Vec<_> = motion
            .channels
            .iter()
            .copied()
            .filter(|channel| {
                self.engine
                    .realized_switcher()
                    .overlay(*channel)
                    .is_transitioning()
                    && !titles.iter().any(|(_, shown_on, _)| shown_on == channel)
            })
            .collect();
        (!titles.is_empty() || !channels.is_empty()).then_some(ActiveMotion {
            revision: pending.revision,
            titles,
            channels,
            switcher: is_program_transition(&pending.command),
        })
    }

    /// Realizes one runtime action the engine applied on this tick:
    /// publishes its realization, or starts tracking the timed work that
    /// realizes it later. `motion` is what it changed of the on-air
    /// animations.
    fn realize_pending(
        &mut self,
        server: &ServerIdentity,
        pending: &PendingRuntimeAction,
        motion: &EngineActionMotion,
        generation: u64,
        publish: bool,
    ) -> Result<Vec<RuntimeEventMessage>, ControlError> {
        let mut events = self.supersede_motions(server, pending, motion, generation, publish)?;
        // A command that changed Program or Preview is realized once the
        // switcher settles, whatever overlay or title motion it started:
        // its realization releases the clients' held buses. Fade to Black
        // is realized when its own fade completes.
        let motion_started = (!pending.changes_buses
            && !matches!(&pending.command, EngineCommand::FadeToBlack { .. }))
        .then(|| self.motion_started(pending, motion))
        .flatten();
        if let Some(active) = motion_started {
            // Realized once its motion has played (Protocol 2.86).
            self.active_motions.push(active);
        } else if is_program_transition(&pending.command) {
            self.active_transitions.push(ActiveTransition {
                revision: pending.revision,
                generation,
            });
        } else if matches!(&pending.command, EngineCommand::FadeToBlack { .. }) {
            if let Some(superseded) = self.active_fade_to_black.replace(ActiveTransition {
                revision: pending.revision,
                generation,
            }) && publish
            {
                events.push(self.runtime_superseded(
                    server,
                    superseded.revision,
                    generation,
                    pending.revision,
                )?);
            }
        } else if publish {
            events.push(self.runtime_realized(
                server,
                pending.revision,
                generation,
                runtime_domain(&pending.command),
            )?);
        }
        Ok(events)
    }

    /// A command that interrupts a motion still playing (a re-take during
    /// an Out phase, an off-air during an In phase, another take or off of
    /// an overlay channel in transition) abandons it: the command that
    /// started it is superseded by `pending`, never realized. A title phase
    /// the command leaves playing as it was (an off-air during the Out
    /// phase) keeps waiting.
    fn supersede_motions(
        &mut self,
        server: &ServerIdentity,
        pending: &PendingRuntimeAction,
        motion: &EngineActionMotion,
        generation: u64,
        publish: bool,
    ) -> Result<Vec<RuntimeEventMessage>, ControlError> {
        let interrupts = |active: &ActiveMotion| {
            active.titles.iter().any(|(input, channel, air)| {
                match motion.titles.iter().find(|(changed, _)| changed == input) {
                    Some((_, now)) => *now != Some(*air),
                    // Its channel changed under it.
                    None => motion.channels.contains(channel),
                }
            }) || active
                .channels
                .iter()
                .any(|channel| motion.channels.contains(channel))
        };
        let (abandoned, kept) = std::mem::take(&mut self.active_motions)
            .into_iter()
            .partition::<Vec<_>, _>(interrupts);
        self.active_motions = kept;
        if !publish {
            return Ok(Vec::new());
        }
        abandoned
            .into_iter()
            .map(|active| {
                self.runtime_superseded(server, active.revision, generation, pending.revision)
            })
            .collect()
    }

    /// Realizes each command whose motion has played.
    fn end_motions(
        &mut self,
        server: &ServerIdentity,
        generation: u64,
        publish: bool,
    ) -> Result<Vec<RuntimeEventMessage>, ControlError> {
        let (ended, playing) = std::mem::take(&mut self.active_motions)
            .into_iter()
            .partition::<Vec<_>, _>(|active| {
                (!active.switcher || self.switcher_settled())
                    && !active
                        .titles
                        .iter()
                        .any(|(input, _, air)| self.title_in_motion(*input, *air))
                    && !active.channels.iter().any(|channel| {
                        self.engine
                            .realized_switcher()
                            .overlay(*channel)
                            .is_transitioning()
                    })
            });
        self.active_motions = playing;
        if !publish {
            return Ok(Vec::new());
        }
        ended
            .into_iter()
            .map(|active| self.runtime_realized(server, active.revision, generation, "switcher"))
            .collect()
    }

    /// Whether the realized switcher has settled on the desired Program
    /// and Preview, with no transition running.
    fn switcher_settled(&self) -> bool {
        self.engine.realized_switcher().transition().is_none()
            && self.engine.realized_switcher().program()
                == self.engine.show().desired_switcher().program()
            && self.engine.realized_switcher().preview()
                == self.engine.show().desired_switcher().preview()
    }

    fn take_completed_switcher_operations(&mut self) -> Vec<ActiveTransition> {
        let mut completed = if self.switcher_settled() {
            std::mem::take(&mut self.active_transitions)
        } else {
            Vec::new()
        };
        let fade_to_black = (!self.engine.realized_switcher().fade_to_black_is_automatic()
            && self.engine.realized_fade_to_black() == self.engine.desired_fade_to_black())
        .then(|| self.active_fade_to_black.take())
        .flatten();
        completed.extend(fade_to_black);
        completed.sort_by_key(|operation| operation.generation);
        completed
    }

    fn runtime_realized(
        &mut self,
        server: &ServerIdentity,
        revision: u64,
        generation: u64,
        domain: &'static str,
    ) -> Result<RuntimeEventMessage, ControlError> {
        let event = RuntimeLifecycleEvent::Realized {
            domain: domain.to_owned(),
            manual_transition: protocol_manual_status(self.engine.realized_manual_transition()),
            fade_to_black: protocol_fade_to_black_state(self.engine.realized_fade_to_black()),
        };
        self.runtime_event(server, revision, generation, event)
    }

    fn runtime_superseded(
        &mut self,
        server: &ServerIdentity,
        revision: u64,
        generation: u64,
        by_revision: u64,
    ) -> Result<RuntimeEventMessage, ControlError> {
        self.runtime_event(
            server,
            revision,
            generation,
            RuntimeLifecycleEvent::Superseded { by_revision },
        )
    }

    fn runtime_event(
        &mut self,
        server: &ServerIdentity,
        revision: u64,
        generation: u64,
        event: RuntimeLifecycleEvent,
    ) -> Result<RuntimeEventMessage, ControlError> {
        if generation != self.runtime_sequence_generation {
            if generation < self.runtime_sequence_generation {
                return Err(ControlError::RuntimeGenerationOutOfOrder);
            }
            self.runtime_sequence_generation = generation;
            self.runtime_sequence = 0;
        }
        self.runtime_sequence = self
            .runtime_sequence
            .checked_add(1)
            .ok_or(ControlError::RuntimeSequenceExhausted)?;
        Ok(RuntimeEventMessage {
            server: server.clone(),
            revision,
            generation,
            sequence: self.runtime_sequence,
            event,
        })
    }

    fn publish(&mut self, events: &[LiveEvent]) -> Vec<SubscriberFailure> {
        if let Some(held) = self.held_publications.as_mut() {
            held.extend_from_slice(events);
            return Vec::new();
        }
        let mut failures = Vec::new();
        for event in events {
            self.subscribers.retain(|id, subscriber| {
                let failure = match subscriber.sender.try_send(event.clone()) {
                    Ok(()) => return true,
                    Err(TrySendError::Full(_)) => SubscriberFailureReason::SlowClient,
                    Err(TrySendError::Disconnected(_)) => SubscriberFailureReason::Disconnected,
                };
                match subscriber.failure.lock() {
                    Ok(mut status) => *status = Some(failure),
                    Err(poisoned) => *poisoned.into_inner() = Some(failure),
                }
                failures.push(SubscriberFailure {
                    subscriber: *id,
                    reason: failure,
                });
                false
            });
        }
        failures
    }
}

const fn runtime_domain(command: &EngineCommand) -> &'static str {
    match command {
        EngineCommand::ReorderInputs { .. }
        | EngineCommand::RenameInput { .. }
        | EngineCommand::AddInput { .. }
        | EngineCommand::RemoveInput { .. }
        | EngineCommand::SetEditLock { .. }
        | EngineCommand::SetTitleFields { .. }
        | EngineCommand::SetTitleRow { .. }
        | EngineCommand::SetPlaylist { .. }
        | EngineCommand::SetCueList { .. }
        | EngineCommand::SetScript { .. }
        | EngineCommand::Grade(_)
        | EngineCommand::TitleAnimation(_)
        | EngineCommand::SceneAnimation(_)
        | EngineCommand::AnimationPreset(_)
        | EngineCommand::SetTransitionFavorite { .. }
        | EngineCommand::InputLifecycle(_)
        | EngineCommand::SceneLayer(_)
        | EngineCommand::SetSceneFlatten { .. }
        | EngineCommand::SetFadeToBlackOutput { .. }
        | EngineCommand::SetFadeToBlackOutputDuration { .. }
        | EngineCommand::SetFadeToBlackCurve { .. }
        | EngineCommand::SetSafeAreaGuides { .. }
        | EngineCommand::SetScopeMonitor { .. }
        | EngineCommand::SetDisplayOutput { .. }
        | EngineCommand::SetLogicalOutput { .. }
        | EngineCommand::SetSecondaryMix { .. }
        | EngineCommand::SetInputVideoDelay { .. }
        | EngineCommand::SetAliasEffects { .. }
        | EngineCommand::SetInputFreeze { .. }
        | EngineCommand::SetLiveLan(_)
        | EngineCommand::SetAlertRule(_)
        | EngineCommand::SetNetworkStream { .. }
        | EngineCommand::SetCaptureSettings { .. }
        | EngineCommand::SetStreamTarget { .. } => "project",
        EngineCommand::Replay(operation) if !operation.is_live() => "project",
        EngineCommand::Replay(_) => "replay",
        EngineCommand::Reel(operation) => reel::journal_channel(operation),
        EngineCommand::AudioMixer(edit) if !edit.is_live() => "project",
        EngineCommand::SetInputAudioStrip { .. } | EngineCommand::AudioMixer(_) => "audio",
        EngineCommand::MediaList(edit) if !edit.operation.is_live() => "project",
        EngineCommand::Media(_) | EngineCommand::MediaList(_) => "media",
        _ => "switcher",
    }
}

/// Returns the target-free authorization class of one wire command.
///
/// Adding and removing inputs change the durable catalogue, so they are
/// project edits. Undo and redo are project edits. The edit padlock is also
/// `EditProject`:
/// it is an operator guard against accidental edits, not an access-control
/// boundary, so anyone who may edit may also guard (or release) their edits.
/// Roles remain the access-control mechanism; a Viewer or an Operator without
/// `edit_project` can neither edit nor toggle the padlock.
///
/// Saving title fields edits project content, so it is `EditProject` (the
/// Graphics role); taking a title on or off air switches, so it is
/// `Transition`. A take that also carries field values additionally needs
/// `EditProject` ([`additional_command_class`]).
///
/// Grade edits (input, program, and library grades and LUT imports) change
/// the project's look like title content, so they are `EditProject` (the
/// Graphics role), never switching. Title animation edits change a title
/// template like a field save, so they are `EditProject` too. Assigning a
/// favourite transition button configures switching like a Stinger slot, so
/// it is `Transition`.
/// Media transport is an operator control like a title take; a media
/// playback setting is a project edit (Protocol 2.37).
const fn media_command_class(operation: fm_protocol::MediaOperation) -> CommandClass {
    if operation.is_transport() {
        CommandClass::Transition
    } else {
        CommandClass::EditProject
    }
}

/// Stepping through a media list is an operator control like media
/// transport; creating or editing one edits the project (IN-006).
const fn media_list_command_class(operation: &fm_protocol::MediaListOperation) -> CommandClass {
    if matches!(
        operation,
        fm_protocol::MediaListOperation::Navigate(_)
            | fm_protocol::MediaListOperation::Advance { .. }
    ) {
        CommandClass::Transition
    } else {
        CommandClass::EditProject
    }
}

#[allow(clippy::too_many_lines)]
const fn command_class(payload: &CommandPayload) -> CommandClass {
    match payload {
        // Replay settings edit the project; marking, capturing, and playing
        // replays is an operator control, like a media transport (OR-012).
        CommandPayload::Replay(operation) => {
            if operation.is_live() {
                CommandClass::Transition
            } else {
                CommandClass::EditProject
            }
        }
        // A reel edit changes the project; export control is an operator
        // control, like a media transport (OR-013).
        CommandPayload::Reel(operation) => reel::command_class(operation),
        CommandPayload::MediaList { operation, .. } => media_list_command_class(operation),
        CommandPayload::SetTitleAnimation { .. }
        | CommandPayload::ApplyTitleAnimationPreset { .. }
        | CommandPayload::ApplyTitleAnimationUserPreset { .. }
        | CommandPayload::ApplySceneAnimationUserPreset { .. }
        | CommandPayload::AddAnimationPreset { .. }
        | CommandPayload::RenameAnimationPreset { .. }
        | CommandPayload::RemoveAnimationPreset { .. }
        | CommandPayload::StretchTitleAnimation { .. }
        | CommandPayload::SetSceneAnimation { .. }
        | CommandPayload::ApplySceneAnimationPreset { .. }
        | CommandPayload::StretchSceneAnimation { .. }
        | CommandPayload::SetInputGrade { .. }
        | CommandPayload::SetLayerGrade { .. }
        | CommandPayload::SetProgramGrade { .. }
        | CommandPayload::AddLibraryGrade { .. }
        | CommandPayload::UpdateLibraryGrade { .. }
        | CommandPayload::RemoveLibraryGrade { .. }
        | CommandPayload::ImportGradeLut { .. }
        | CommandPayload::RemoveGradeLut { .. }
        | CommandPayload::ReorderInputs { .. }
        | CommandPayload::RenameInput { .. }
        | CommandPayload::AddInput { .. }
        | CommandPayload::RemoveInput { .. }
        | CommandPayload::Undo { .. }
        | CommandPayload::Redo { .. }
        | CommandPayload::SetEditLock { .. }
        | CommandPayload::SetTitleFields { .. }
        | CommandPayload::SetTitleRow { .. }
        | CommandPayload::TitlePreview { .. }
        | CommandPayload::Scoreboard { .. }
        | CommandPayload::Crawl { .. }
        | CommandPayload::SetTitleFieldExposure { .. }
        | CommandPayload::SetShortcut { .. }
        | CommandPayload::RemoveShortcut { .. }
        | CommandPayload::SetPlaylist { .. }
        | CommandPayload::SetCueList { .. }
        | CommandPayload::RemoveCueList { .. }
        | CommandPayload::SetScript { .. }
        | CommandPayload::RemoveScript { .. }
        | CommandPayload::InputLifecycle(_)
        | CommandPayload::SceneLayer(_)
        | CommandPayload::SetSceneFlatten { .. }
        | CommandPayload::SetDisplayOutput { .. }
        | CommandPayload::ClearDisplayOutput { .. }
        | CommandPayload::SetLogicalOutput { .. }
        | CommandPayload::ClearLogicalOutput { .. }
        | CommandPayload::SetSecondaryMix { .. }
        | CommandPayload::ClearSecondaryMix { .. }
        | CommandPayload::SetInputVideoDelay { .. }
        | CommandPayload::SetAliasEffects { .. }
        | CommandPayload::SetNetworkStream { .. }
        | CommandPayload::SetCaptureSettings { .. }
        | CommandPayload::SetStreamTarget { .. }
        | CommandPayload::RemoveStreamTarget { .. }
        | CommandPayload::SetLiveLan { .. }
        | CommandPayload::SetAlertRule(_)
        | CommandPayload::SetScopeMonitor { .. } => CommandClass::EditProject,
        CommandPayload::TakeTitle { .. } | CommandPayload::TitleOffAir { .. } => {
            CommandClass::Transition
        }
        CommandPayload::Media { operation, .. } => media_command_class(*operation),
        // Mixer labels and groups are project edits an audio operator owns.
        CommandPayload::SetInputAudioStrip { .. } | CommandPayload::AudioMixer(_) => {
            CommandClass::ControlAudio
        }
        CommandPayload::SelectPreview { .. } => CommandClass::SelectPreview,
        // Which outputs Fade to Black fades belongs to the switcher operator
        // (like overlay output inclusion).
        // Stepping a slideshow or a document is an operator control, like a
        // media transport.
        CommandPayload::PageNavigate { .. }
        | CommandPayload::SetFadeToBlackOutput { .. }
        | CommandPayload::SetFadeToBlackOutputDuration { .. }
        | CommandPayload::SetFadeToBlackCurve { .. }
        | CommandPayload::SetSafeAreaGuides { .. }
        | CommandPayload::Cut
        | CommandPayload::Fade { .. }
        | CommandPayload::AlphaFade { .. }
        | CommandPayload::Slide { .. }
        | CommandPayload::Zoom { .. }
        | CommandPayload::Transition { .. }
        | CommandPayload::SetTransitionFavorite { .. }
        | CommandPayload::Stinger { .. }
        | CommandPayload::ConfigureStinger { .. }
        | CommandPayload::RemoveStinger { .. }
        | CommandPayload::TakeOverlay { .. }
        | CommandPayload::UpdateOverlay { .. }
        | CommandPayload::OverlayOff { .. }
        | CommandPayload::SetOverlayOutputInclusion { .. }
        | CommandPayload::ConfigureOverlayTransition { .. }
        | CommandPayload::ConfigureOverlayAppearance { .. }
        | CommandPayload::QueueOverlay { .. }
        | CommandPayload::TakeNextOverlay { .. }
        | CommandPayload::Wipe { .. }
        | CommandPayload::FadeToBlack { .. }
        | CommandPayload::StartManualTransition { .. }
        | CommandPayload::SetManualTransitionPosition { .. }
        | CommandPayload::CommitManualTransition
        | CommandPayload::CancelManualTransition
        | CommandPayload::StreamStart { .. }
        | CommandPayload::StreamStop { .. }
        | CommandPayload::StreamRetry { .. }
        | CommandPayload::StreamStartAll
        | CommandPayload::StreamStopAll
        | CommandPayload::RecordStart { .. }
        | CommandPayload::RecordStop { .. }
        | CommandPayload::PlaylistControl { .. }
        | CommandPayload::PlaylistAdvance { .. }
        | CommandPayload::CueControl { .. }
        | CommandPayload::CueAdvance { .. }
        | CommandPayload::RunScript { .. }
        | CommandPayload::StopScript { .. }
        | CommandPayload::SecondaryMixCut { .. }
        | CommandPayload::SecondaryMixTransition { .. }
        | CommandPayload::SecondaryMixFadeToBlack { .. }
        | CommandPayload::SecondaryMixStartTBar { .. }
        | CommandPayload::SecondaryMixSetTBarPosition { .. }
        | CommandPayload::SecondaryMixCommitTBar { .. }
        | CommandPayload::SecondaryMixCancelTBar { .. }
        | CommandPayload::SetInputFreeze { .. }
        // A fire needs `transition` like a cue GO or a script run, plus the
        // class of every action it performs (see `action_authority`).
        | CommandPayload::FireShortcut { .. } => CommandClass::Transition,
    }
}

/// Returns the second class a command needs beyond [`command_class`], other
/// than undo and redo (which need the class of the edit they resolve to).
///
/// A title take that carries field values saves content as it switches, so
/// it also needs `EditProject`; an empty take only switches.
const fn additional_command_class(payload: &CommandPayload) -> Option<CommandClass> {
    match payload {
        CommandPayload::TakeTitle { fields, .. } if !fields.is_empty() => {
            Some(CommandClass::EditProject)
        }
        _ => None,
    }
}

fn input_audio_strip_engine_command(payload: &CommandPayload) -> EngineCommand {
    let CommandPayload::SetInputAudioStrip {
        input,
        gain_millidb,
        balance_basis_points,
        pan_basis_points,
        muted,
        soloed,
        follow_video,
        delay_samples,
        sends,
    } = payload
    else {
        unreachable!("only input audio strip commands are delegated")
    };
    EngineCommand::SetInputAudioStrip {
        input: input.to_domain(),
        state: EngineInputAudioStripState {
            gain_millidb: *gain_millidb,
            balance_basis_points: *balance_basis_points,
            pan_basis_points: *pan_basis_points,
            muted: *muted,
            soloed: *soloed,
            follow_video: *follow_video,
            delay_samples: *delay_samples,
            sends: *sends,
        },
    }
}

#[allow(clippy::too_many_lines)] // one arm per payload family
fn engine_command(payload: &CommandPayload) -> EngineCommand {
    match payload {
        CommandPayload::Replay(operation) => {
            EngineCommand::Replay(replay::engine_operation(operation))
        }
        CommandPayload::Reel(operation) => EngineCommand::Reel(reel::engine_operation(operation)),
        CommandPayload::SetAlertRule(setting) => EngineCommand::SetAlertRule(*setting),
        payload @ (CommandPayload::ReorderInputs { .. }
        | CommandPayload::RenameInput { .. }
        | CommandPayload::AddInput { .. }
        | CommandPayload::RemoveInput { .. }) => input_catalogue_engine_command(payload),
        payload @ CommandPayload::SetInputAudioStrip { .. } => {
            input_audio_strip_engine_command(payload)
        }
        CommandPayload::SelectPreview { input } => EngineCommand::SelectPreview(input.to_domain()),
        CommandPayload::Cut => EngineCommand::Cut,
        CommandPayload::Fade { duration_frames } => EngineCommand::Fade {
            duration_frames: *duration_frames,
        },
        CommandPayload::AlphaFade { duration_frames } => EngineCommand::AlphaFade {
            duration_frames: *duration_frames,
        },
        CommandPayload::Slide { duration_frames } => EngineCommand::Slide {
            duration_frames: *duration_frames,
        },
        CommandPayload::Zoom { duration_frames } => EngineCommand::Zoom {
            duration_frames: *duration_frames,
        },
        CommandPayload::Transition {
            kind,
            duration_frames,
        } => EngineCommand::Transition {
            kind: transition::domain_transition_kind(*kind),
            duration_frames: *duration_frames,
        },
        CommandPayload::SetTransitionFavorite { slot, favorite } => {
            transition::set_favorite_command(*slot, *favorite)
        }
        CommandPayload::Media { input, operation } => {
            media::media_engine_command(*input, *operation)
        }
        CommandPayload::PageNavigate { input, navigation } => EngineCommand::PageNavigate {
            input: input.to_domain(),
            navigation: *navigation,
        },
        CommandPayload::InputLifecycle(operation) => {
            EngineCommand::InputLifecycle(input_lifecycle::engine_edit(operation))
        }
        CommandPayload::SceneLayer(edit) => scene_layer::scene_layer_engine_command(edit),
        payload @ CommandPayload::SetSceneFlatten { .. } => {
            scene_flatten::engine_command(payload).expect("a scene-flatten payload")
        }
        CommandPayload::AudioMixer(operation) => audio_mixer::engine_command(operation),
        CommandPayload::SetFadeToBlackOutput { output, affected } => {
            EngineCommand::SetFadeToBlackOutput {
                output: output.to_domain(),
                affected: *affected,
            }
        }
        CommandPayload::SetFadeToBlackOutputDuration {
            output,
            duration_frames,
        } => EngineCommand::SetFadeToBlackOutputDuration {
            output: output.to_domain(),
            duration_frames: *duration_frames,
        },
        CommandPayload::SetFadeToBlackCurve { curve } => {
            EngineCommand::SetFadeToBlackCurve { curve: *curve }
        }
        payload @ CommandPayload::SetSafeAreaGuides { .. } => {
            safe_areas::engine_command(payload).expect("a safe-area payload")
        }
        payload @ CommandPayload::SetScopeMonitor { .. } => {
            scope_monitor::engine_command(payload).expect("a scope-monitor payload")
        }
        payload @ (CommandPayload::SetDisplayOutput { .. }
        | CommandPayload::ClearDisplayOutput { .. }) => {
            display_output::engine_command(payload).expect("a display-output payload")
        }
        payload @ (CommandPayload::SetLogicalOutput { .. }
        | CommandPayload::ClearLogicalOutput { .. }) => {
            logical_output::engine_command(payload).expect("a logical-output payload")
        }
        payload @ (CommandPayload::SetSecondaryMix { .. }
        | CommandPayload::ClearSecondaryMix { .. }
        | CommandPayload::SecondaryMixCut { .. }
        | CommandPayload::SecondaryMixTransition { .. }
        | CommandPayload::SecondaryMixFadeToBlack { .. }
        | CommandPayload::SecondaryMixStartTBar { .. }
        | CommandPayload::SecondaryMixSetTBarPosition { .. }
        | CommandPayload::SecondaryMixCommitTBar { .. }
        | CommandPayload::SecondaryMixCancelTBar { .. }) => {
            secondary_mix::engine_command(payload).expect("a secondary-mix payload")
        }
        payload @ CommandPayload::SetInputVideoDelay { .. } => {
            input_video_delay::engine_command(payload).expect("an input-video-delay payload")
        }
        payload @ CommandPayload::SetInputFreeze { .. } => {
            input_freeze::engine_command(payload).expect("an input-freeze payload")
        }
        CommandPayload::SetAliasEffects { input, effects } => EngineCommand::SetAliasEffects {
            input: input.to_domain(),
            effects: effects
                .iter()
                .map(|effect| {
                    fm_model::LayerEffect::new(effect.name.clone(), effect.parameters.clone())
                })
                .collect(),
        },
        CommandPayload::SetNetworkStream { .. } => {
            unreachable!("network stream edits resolve their URL against the show")
        }
        CommandPayload::StreamRetry { .. }
        | CommandPayload::StreamStartAll
        | CommandPayload::StreamStopAll
        | CommandPayload::SetStreamTarget { .. }
        | CommandPayload::RemoveStreamTarget { .. } => {
            unreachable!("stream destination commands resolve against the show")
        }
        CommandPayload::SetLiveLan { .. } => {
            unreachable!("LiveLAN edits resolve their PIN against the show")
        }
        CommandPayload::SetCaptureSettings { input, settings } => {
            capture::engine_command(*input, settings)
        }
        payload @ (CommandPayload::Stinger { .. }
        | CommandPayload::ConfigureStinger { .. }
        | CommandPayload::RemoveStinger { .. }) => stinger_engine_command(payload),
        payload @ (CommandPayload::TakeOverlay { .. }
        | CommandPayload::UpdateOverlay { .. }
        | CommandPayload::OverlayOff { .. }
        | CommandPayload::SetOverlayOutputInclusion { .. }
        | CommandPayload::ConfigureOverlayTransition { .. }
        | CommandPayload::ConfigureOverlayAppearance { .. }
        | CommandPayload::QueueOverlay { .. }
        | CommandPayload::TakeNextOverlay { .. }) => overlay_engine_command(payload),
        CommandPayload::Wipe { duration_frames } => EngineCommand::Wipe {
            duration_frames: *duration_frames,
        },
        CommandPayload::FadeToBlack {
            active,
            duration_frames,
        } => EngineCommand::FadeToBlack {
            active: *active,
            duration_frames: *duration_frames,
        },
        CommandPayload::StartManualTransition { kind } => EngineCommand::StartManualTransition {
            kind: engine_manual_kind(*kind),
        },
        CommandPayload::SetManualTransitionPosition { position } => {
            EngineCommand::SetManualTransitionPosition {
                position: engine_manual_position(*position),
            }
        }
        CommandPayload::CommitManualTransition => EngineCommand::CommitManualTransition,
        CommandPayload::CancelManualTransition => EngineCommand::CancelManualTransition,
        CommandPayload::StreamStart { target } => EngineCommand::StreamStart {
            target: domain_stream_target(*target),
        },
        CommandPayload::StreamStop { target } => EngineCommand::StreamStop {
            target: domain_stream_target(*target),
        },
        CommandPayload::RecordStart { recorder } => EngineCommand::RecordStart {
            recorder: domain_recorder_slot(*recorder),
        },
        CommandPayload::RecordStop { recorder } => EngineCommand::RecordStop {
            recorder: domain_recorder_slot(*recorder),
        },
        payload @ (CommandPayload::Undo { .. }
        | CommandPayload::Redo { .. }
        | CommandPayload::SetEditLock { .. }) => edit_engine_command(payload),
        payload @ (CommandPayload::SetTitleFields { .. }
        | CommandPayload::SetTitleRow { .. }
        | CommandPayload::TitlePreview { .. }
        | CommandPayload::Scoreboard { .. }
        | CommandPayload::Crawl { .. }
        | CommandPayload::TakeTitle { .. }
        | CommandPayload::TitleOffAir { .. }) => title_engine_command(payload),
        payload @ CommandPayload::SetTitleFieldExposure { .. } => {
            title_animation::title_exposure_engine_command(payload)
        }
        payload @ (CommandPayload::SetPlaylist { .. }
        | CommandPayload::PlaylistControl { .. }
        | CommandPayload::PlaylistAdvance { .. }) => playlist::playlist_engine_command(payload),
        payload @ (CommandPayload::SetCueList { .. }
        | CommandPayload::RemoveCueList { .. }
        | CommandPayload::CueControl { .. }
        | CommandPayload::CueAdvance { .. }) => cue::cue_engine_command(payload),
        payload @ CommandPayload::MediaList { .. } => {
            media_list::media_list_engine_command(payload)
        }
        payload @ (CommandPayload::SetScript { .. }
        | CommandPayload::RemoveScript { .. }
        | CommandPayload::RunScript { .. }
        | CommandPayload::StopScript { .. }) => script::script_engine_command(payload),
        payload @ (CommandPayload::SetShortcut { .. }
        | CommandPayload::RemoveShortcut { .. }
        | CommandPayload::FireShortcut { .. }) => shortcut::shortcut_engine_command(payload),
        payload @ (CommandPayload::SetInputGrade { .. }
        | CommandPayload::SetLayerGrade { .. }
        | CommandPayload::SetProgramGrade { .. }
        | CommandPayload::AddLibraryGrade { .. }
        | CommandPayload::UpdateLibraryGrade { .. }
        | CommandPayload::RemoveLibraryGrade { .. }
        | CommandPayload::ImportGradeLut { .. }
        | CommandPayload::RemoveGradeLut { .. }) => grade::grade_engine_command(payload),
        payload @ (CommandPayload::SetTitleAnimation { .. }
        | CommandPayload::ApplyTitleAnimationPreset { .. }
        | CommandPayload::StretchTitleAnimation { .. }
        | CommandPayload::ApplyTitleAnimationUserPreset { .. }) => {
            title_animation::title_animation_engine_command(payload)
        }
        payload @ (CommandPayload::SetSceneAnimation { .. }
        | CommandPayload::ApplySceneAnimationPreset { .. }
        | CommandPayload::StretchSceneAnimation { .. }
        | CommandPayload::ApplySceneAnimationUserPreset { .. }) => {
            scene_animation::scene_animation_engine_command(payload)
        }
        payload @ (CommandPayload::AddAnimationPreset { .. }
        | CommandPayload::RenameAnimationPreset { .. }
        | CommandPayload::RemoveAnimationPreset { .. }) => {
            animation_preset::animation_preset_engine_command(payload)
        }
    }
}

/// Whether `payload` is a cue list or shortcut edit carrying a hidden
/// title value marker (Protocol 2.104).
fn carries_hidden_title_value(payload: &CommandPayload) -> bool {
    match payload {
        CommandPayload::SetCueList { spec, .. } => spec.has_hidden_title_value(),
        CommandPayload::SetShortcut { spec, .. } => spec.has_hidden_title_value(),
        _ => false,
    }
}

/// Maps the title commands: field save, take, and off-air.
#[allow(clippy::too_many_lines)] // one arm per title or scoreboard command
fn title_engine_command(payload: &CommandPayload) -> EngineCommand {
    match payload {
        CommandPayload::SetTitleFields {
            input,
            base_revision,
            require,
            fields,
        } => EngineCommand::SetTitleFields {
            input: input.to_domain(),
            base_revision: *base_revision,
            require: match require {
                TitleAirRequirement::OffAir => EngineTitleAirRequirement::OffAir,
                TitleAirRequirement::OnAir => EngineTitleAirRequirement::OnAir,
            },
            fields: domain_title_fields(fields),
        },
        CommandPayload::SetTitleRow {
            input,
            base_revision,
            require,
            values,
            keep_live,
        } => EngineCommand::SetTitleRow {
            input: input.to_domain(),
            base_revision: *base_revision,
            require: match require {
                TitleAirRequirement::OffAir => EngineTitleAirRequirement::OffAir,
                TitleAirRequirement::OnAir => EngineTitleAirRequirement::OnAir,
            },
            values: values
                .iter()
                .map(|value| (value.field.clone(), value.value.clone()))
                .collect(),
            keep_live: *keep_live,
        },
        CommandPayload::Crawl { input, operation } => EngineCommand::Crawl {
            input: input.to_domain(),
            operation: match operation {
                fm_protocol::CrawlOperation::SetTexts { texts } => EngineCrawlOperation::SetTexts {
                    texts: texts.clone(),
                },
                fm_protocol::CrawlOperation::SetDocument { document } => {
                    EngineCrawlOperation::SetDocument {
                        document: document.clone(),
                    }
                }
            },
        },
        CommandPayload::Scoreboard { input, operation } => EngineCommand::Scoreboard {
            input: input.to_domain(),
            operation: match operation {
                fm_protocol::ScoreboardOperation::Init {
                    preset,
                    home_name,
                    home_abbreviation,
                    away_name,
                    away_abbreviation,
                } => EngineScoreboardOperation::Init {
                    preset: match preset {
                        fm_protocol::ScoreboardPreset::Basketball => {
                            EngineScoreboardPreset::Basketball
                        }
                        fm_protocol::ScoreboardPreset::AmericanFootball => {
                            EngineScoreboardPreset::AmericanFootball
                        }
                        fm_protocol::ScoreboardPreset::IceHockey => {
                            EngineScoreboardPreset::IceHockey
                        }
                        fm_protocol::ScoreboardPreset::Soccer => EngineScoreboardPreset::Soccer,
                    },
                    home_name: home_name.clone(),
                    home_abbreviation: home_abbreviation.clone(),
                    away_name: away_name.clone(),
                    away_abbreviation: away_abbreviation.clone(),
                },
                fm_protocol::ScoreboardOperation::Action {
                    expected_revision,
                    entries,
                } => EngineScoreboardOperation::Action {
                    expected_revision: *expected_revision,
                    entries: entries
                        .iter()
                        .map(|entry| (entry.key.clone(), entry.value.clone()))
                        .collect(),
                },
            },
        },
        CommandPayload::TitlePreview { input, operation } => EngineCommand::SetTitlePreview {
            input: input.to_domain(),
            operation: match operation {
                fm_protocol::TitlePreviewOperation::Stage { policy, values } => {
                    EngineTitlePreviewOperation::Stage {
                        policy: match policy {
                            fm_protocol::TitlePreviewPolicy::RequireComplete => {
                                EngineTitlePreviewPolicy::RequireComplete
                            }
                            fm_protocol::TitlePreviewPolicy::KeepLiveOnError => {
                                EngineTitlePreviewPolicy::KeepLiveOnError
                            }
                        },
                        values: values
                            .iter()
                            .map(|value| (value.field.clone(), value.value.clone()))
                            .collect(),
                    }
                }
                fm_protocol::TitlePreviewOperation::Commit {
                    base_revision,
                    require,
                } => EngineTitlePreviewOperation::Commit {
                    base_revision: *base_revision,
                    require: match require {
                        TitleAirRequirement::OffAir => EngineTitleAirRequirement::OffAir,
                        TitleAirRequirement::OnAir => EngineTitleAirRequirement::OnAir,
                    },
                },
                fm_protocol::TitlePreviewOperation::Discard => EngineTitlePreviewOperation::Discard,
            },
        },
        CommandPayload::TakeTitle {
            input,
            channel,
            base_revision,
            fields,
        } => EngineCommand::TakeTitle {
            input: input.to_domain(),
            channel: domain_overlay_channel(*channel),
            base_revision: *base_revision,
            fields: domain_title_fields(fields),
        },
        CommandPayload::TitleOffAir { input } => EngineCommand::TitleOffAir {
            input: input.to_domain(),
        },
        _ => unreachable!("only title commands are delegated"),
    }
}

fn domain_title_fields(fields: &[TitleFieldUpdate]) -> Vec<(FieldId, FieldValue)> {
    fields
        .iter()
        .map(|update| {
            let value = match &update.value {
                TitleFieldValue::Text(text) => FieldValue::Text(text.clone()),
                TitleFieldValue::Number(number) => FieldValue::Number(*number),
                TitleFieldValue::Color {
                    red,
                    green,
                    blue,
                    alpha,
                } => FieldValue::Color(TitleColor::new(*red, *green, *blue, *alpha)),
                TitleFieldValue::Image { asset_uri } => {
                    FieldValue::Image(ImageSource::new(asset_uri.clone()))
                }
            };
            (FieldId::new(update.field.get()), value)
        })
        .collect()
}

fn wire_title_value(value: &FieldValue) -> TitleFieldValue {
    match value {
        FieldValue::Text(text) => TitleFieldValue::Text(text.clone()),
        FieldValue::Number(number) => TitleFieldValue::Number(*number),
        FieldValue::Color(color) => TitleFieldValue::Color {
            red: color.r,
            green: color.g,
            blue: color.b,
            alpha: color.a,
        },
        FieldValue::Image(image) => TitleFieldValue::Image {
            asset_uri: image.asset.clone(),
        },
    }
}

/// A title's complete values in strictly ascending field order.
fn wire_title_fields(title: &EngineTitle) -> Vec<TitleFieldUpdate> {
    title
        .fields
        .values()
        .iter()
        .map(|(field, value)| TitleFieldUpdate {
            field: WireTitleFieldId::new(field.get()),
            value: wire_title_value(value),
        })
        .collect()
}

/// The `title_changed` payload for `input` in the post-command `engine`.
fn title_changed(engine: &Engine, input: InputId) -> EventPayload {
    let title = engine
        .show()
        .title(input)
        .expect("an accepted title command names a title input");
    EventPayload::TitleChanged {
        input: WireInputId::from_domain(input),
        field_revision: title.fields.revision(),
        fields: wire_title_fields(title),
        overlays: protocol_overlays(engine.show().desired_switcher().overlays()),
    }
}

/// One `title_state` per title input, ascending by input, at the engine's
/// current revision.
fn title_states(engine: &Engine) -> Vec<TitleStateMessage> {
    let revision = engine.revision().get();
    let on_air = engine.titles_on_air();
    let shown = engine.titles_shown();
    engine
        .show()
        .titles()
        .iter()
        .map(|(input, title)| {
            let shown = shown.iter().find(|shown| shown.input == *input);
            // A title take animates the title on its channel; otherwise it
            // plays on Program or Preview (GX-001, Protocol 2.81).
            let air = on_air
                .iter()
                .find(|air| air.input == *input)
                .map(|air| air.frame)
                .or_else(|| shown.and_then(|shown| shown.bus))
                .filter(|air| air.phase_frames != 0 || air.phase == TitleAirPhase::Hold);
            TitleStateMessage {
                revision,
                input: WireInputId::from_domain(*input),
                name: title.name.clone(),
                field_revision: title.fields.revision(),
                phase: air.map_or(TitlePhase::Idle, |air| match air.phase {
                    TitleAirPhase::In => TitlePhase::In,
                    TitleAirPhase::Hold => TitlePhase::Hold,
                    TitleAirPhase::Out => TitlePhase::Out,
                }),
                phase_frame: air.map_or(0, |air| air.phase_frame),
                phase_frames: air.map_or(0, |air| air.phase_frames),
                timeline: shown.map(|shown| fm_protocol::TitleTimelineStatus {
                    shown: match shown.timeline.on {
                        fm_model::TitleShownOn::Air => fm_protocol::TitleShownOn::Air,
                        fm_model::TitleShownOn::Preview => fm_protocol::TitleShownOn::Preview,
                    },
                    since_frame: shown.timeline.since_frame,
                }),
                fields: title
                    .fields
                    .values()
                    .iter()
                    .map(|(field, value)| {
                        let definition = title
                            .fields
                            .definitions()
                            .iter()
                            .find(|definition| definition.id == *field)
                            .expect("every title value has a definition");
                        TitleFieldStatus {
                            field: WireTitleFieldId::new(field.get()),
                            name: definition.name.clone(),
                            value: wire_title_value(value),
                            exposed: definition.exposed,
                            revision: title.fields.field_revision(*field).unwrap_or(0),
                        }
                    })
                    .collect(),
            }
        })
        .collect()
}

/// Maps the input catalogue commands: reorder, rename, add, and remove.
fn input_catalogue_engine_command(payload: &CommandPayload) -> EngineCommand {
    match payload {
        CommandPayload::ReorderInputs { inputs } => EngineCommand::ReorderInputs {
            inputs: inputs.iter().copied().map(WireInputId::to_domain).collect(),
        },
        CommandPayload::RenameInput { input, name } => EngineCommand::RenameInput {
            input: input.to_domain(),
            name: name.clone(),
        },
        CommandPayload::AddInput {
            input,
            name,
            source,
        } => EngineCommand::AddInput {
            input: input.to_domain(),
            name: name.clone(),
            source: engine_input_source(source),
        },
        CommandPayload::RemoveInput { input } => EngineCommand::RemoveInput {
            input: input.to_domain(),
        },
        _ => unreachable!("only input catalogue commands are routed here"),
    }
}

fn engine_input_source(source: &LiveInputSource) -> EngineInputSource {
    match source {
        LiveInputSource::Solid {
            red,
            green,
            blue,
            alpha,
        } => EngineInputSource::Solid {
            red: *red,
            green: *green,
            blue: *blue,
            alpha: *alpha,
        },
        LiveInputSource::Bars => EngineInputSource::Bars,
        LiveInputSource::NetworkStream(config) => EngineInputSource::NetworkStream(config.clone()),
        LiveInputSource::Capture(config) => EngineInputSource::Capture(config.clone()),
        LiveInputSource::SystemAudio(config) => EngineInputSource::SystemAudio(config.clone()),
        LiveInputSource::Image(config) => EngineInputSource::Image(config.clone()),
        LiveInputSource::Slideshow(config) => EngineInputSource::Slideshow(config.clone()),
        LiveInputSource::ScreenCapture(config) => EngineInputSource::ScreenCapture(config.clone()),
        LiveInputSource::Replay => EngineInputSource::Replay,
        LiveInputSource::Alias {
            target,
            crop,
            effects,
            opacity,
            mask,
        } => EngineInputSource::Alias {
            target: target.to_domain(),
            crop: crop.map(|crop| fm_model::CropRect::new(crop.x, crop.y, crop.width, crop.height)),
            effects: effects
                .iter()
                .map(|effect| {
                    fm_model::LayerEffect::new(effect.name.clone(), effect.parameters.clone())
                })
                .collect(),
            opacity: *opacity,
            mask: mask.map(|mask| {
                fm_model::RectMask::new(mask.x, mask.y, mask.width, mask.height)
                    .inverted(mask.invert)
            }),
        },
        LiveInputSource::ProgramFeed => EngineInputSource::MixFeed(fm_model::MixFeed::Program),
        LiveInputSource::PreviewFeed => EngineInputSource::MixFeed(fm_model::MixFeed::Preview),
    }
}

fn wire_input_source(source: &EngineInputSource) -> LiveInputSource {
    match source {
        EngineInputSource::Solid {
            red,
            green,
            blue,
            alpha,
        } => LiveInputSource::Solid {
            red: *red,
            green: *green,
            blue: *blue,
            alpha: *alpha,
        },
        EngineInputSource::Bars => LiveInputSource::Bars,
        EngineInputSource::NetworkStream(config) => LiveInputSource::NetworkStream(config.clone()),
        EngineInputSource::Capture(config) => LiveInputSource::Capture(config.clone()),
        EngineInputSource::SystemAudio(config) => LiveInputSource::SystemAudio(config.clone()),
        EngineInputSource::Image(config) => LiveInputSource::Image(config.clone()),
        EngineInputSource::Slideshow(config) => LiveInputSource::Slideshow(config.clone()),
        EngineInputSource::ScreenCapture(config) => LiveInputSource::ScreenCapture(config.clone()),
        EngineInputSource::Replay => LiveInputSource::Replay,
        EngineInputSource::Alias {
            target,
            crop,
            effects,
            opacity,
            mask,
        } => LiveInputSource::Alias {
            target: WireInputId::from_domain(*target),
            crop: crop.map(|crop| fm_protocol::WireLayerCrop {
                x: crop.x,
                y: crop.y,
                width: crop.width,
                height: crop.height,
            }),
            effects: effects
                .iter()
                .map(|effect| fm_protocol::WireLayerEffect {
                    name: effect.name.clone(),
                    parameters: effect.parameters.clone(),
                })
                .collect(),
            opacity: *opacity,
            mask: mask.map(|mask| fm_protocol::WireLayerMask {
                x: mask.x,
                y: mask.y,
                width: mask.width,
                height: mask.height,
                invert: mask.invert,
            }),
        },
        EngineInputSource::MixFeed(fm_model::MixFeed::Program) => LiveInputSource::ProgramFeed,
        EngineInputSource::MixFeed(fm_model::MixFeed::Preview) => LiveInputSource::PreviewFeed,
    }
}

fn edit_engine_command(payload: &CommandPayload) -> EngineCommand {
    match payload {
        CommandPayload::Undo { expected_edit } => EngineCommand::Undo {
            expected_edit: expected_edit.map(Revision::new),
        },
        CommandPayload::Redo { expected_edit } => EngineCommand::Redo {
            expected_edit: expected_edit.map(Revision::new),
        },
        CommandPayload::SetEditLock { scope, locked } => EngineCommand::SetEditLock {
            scope: match scope {
                EditLockScope::Project => EngineEditLockScope::Project,
                EditLockScope::Input(input) => EngineEditLockScope::Input(input.to_domain()),
            },
            locked: *locked,
        },
        _ => unreachable!("only edit-history and padlock commands are delegated"),
    }
}

/// Returns the project edit an undo or redo would execute if accepted: the
/// top undo entry's inverse or the top redo entry's forward command.
///
/// `None` for every other payload and for an empty stack, which the engine
/// rejects without executing anything. An animation edit carries the
/// animation revision it applies at, so it journals as a revision-checked
/// `title_animation_set`.
fn history_target(engine: &Engine, payload: &CommandPayload) -> Option<EngineCommand> {
    let target = match payload {
        CommandPayload::Undo { .. } => engine
            .undo_entries()
            .last()
            .map(|entry| entry.inverse().clone()),
        CommandPayload::Redo { .. } => engine
            .redo_entries()
            .last()
            .map(|entry| entry.forward().clone()),
        _ => None,
    }?;
    let target = title_animation::checked_history_target(engine, target);
    Some(scene_animation::checked_history_target(engine, target))
}

/// Maps an undoable engine project edit back to its exact wire payload.
///
/// Returns `None` for commands that are not project edits; history entries
/// only ever hold project edits.
#[allow(clippy::too_many_lines)] // one flat arm per undoable edit
fn wire_edit_payload(command: &EngineCommand) -> Option<CommandPayload> {
    Some(match command {
        EngineCommand::RenameInput { input, name } => CommandPayload::RenameInput {
            input: WireInputId::from_domain(*input),
            name: name.clone(),
        },
        EngineCommand::ReorderInputs { inputs } => CommandPayload::ReorderInputs {
            inputs: inputs
                .iter()
                .copied()
                .map(WireInputId::from_domain)
                .collect(),
        },
        EngineCommand::AddInput {
            input,
            name,
            source,
        } => CommandPayload::AddInput {
            input: WireInputId::from_domain(*input),
            name: name.clone(),
            source: wire_input_source(source),
        },
        EngineCommand::RemoveInput { input } => CommandPayload::RemoveInput {
            input: WireInputId::from_domain(*input),
        },
        EngineCommand::ConfigureStinger { slot, descriptor } => CommandPayload::ConfigureStinger {
            slot: WireStingerSlotId::new(slot.number()).expect("domain Stinger slots are bounded"),
            media_input: WireInputId::from_domain(descriptor.media_input),
            preload: descriptor.preload,
            cut_point_frames: descriptor.cut_point_frames,
            audio_policy: match descriptor.audio_policy {
                StingerAudioPolicy::Muted => ProtocolStingerAudioPolicy::Muted,
                StingerAudioPolicy::StingerOnly => ProtocolStingerAudioPolicy::StingerOnly,
                StingerAudioPolicy::MixWithProgram => ProtocolStingerAudioPolicy::MixWithProgram,
            },
            missing_media_fallback: match descriptor.missing_media_fallback {
                MissingMediaFallback::Cut => ProtocolStingerFallback::Cut,
                MissingMediaFallback::Fade => ProtocolStingerFallback::Fade,
                MissingMediaFallback::KeepProgram => ProtocolStingerFallback::KeepProgram,
            },
        },
        EngineCommand::RemoveStinger { slot } => CommandPayload::RemoveStinger {
            slot: WireStingerSlotId::new(slot.number()).expect("domain Stinger slots are bounded"),
        },
        EngineCommand::ConfigureOverlayTransition {
            channel,
            transition,
            duration_frames,
        } => CommandPayload::ConfigureOverlayTransition {
            channel: wire_overlay_channel(*channel),
            transition: transition::wire_overlay_transition(*transition),
            duration_frames: *duration_frames,
        },
        EngineCommand::ConfigureOverlayAppearance {
            channel,
            position,
            border,
        } => CommandPayload::ConfigureOverlayAppearance {
            channel: wire_overlay_channel(*channel),
            position: protocol_overlay_position(*position),
            border: protocol_overlay_border(*border),
        },
        EngineCommand::SetOverlayOutputInclusion {
            channel,
            output,
            included,
        } => CommandPayload::SetOverlayOutputInclusion {
            channel: wire_overlay_channel(*channel),
            output: WireOutputId::from_domain(*output),
            included: *included,
        },
        EngineCommand::Grade(edit) => grade::wire_grade_payload(edit),
        EngineCommand::SetAlertRule(setting) => CommandPayload::SetAlertRule(*setting),
        EngineCommand::InputLifecycle(edit) => {
            CommandPayload::InputLifecycle(input_lifecycle::wire_operation(edit))
        }
        EngineCommand::SceneLayer(edit) => {
            CommandPayload::SceneLayer(scene_layer::wire_scene_layer_edit(edit))
        }
        command @ EngineCommand::SetSceneFlatten { .. } => {
            return scene_flatten::wire_edit_payload(command);
        }
        EngineCommand::SetTransitionFavorite { slot, favorite } => {
            CommandPayload::SetTransitionFavorite {
                slot: *slot,
                favorite: transition::wire_favorite(*favorite),
            }
        }
        EngineCommand::AnimationPreset(edit) => {
            animation_preset::wire_animation_preset_payload(edit)
        }
        EngineCommand::TitleAnimation(edit) => {
            return title_animation::wire_title_animation_payload(edit);
        }
        EngineCommand::SceneAnimation(edit) => {
            return scene_animation::wire_scene_animation_payload(edit);
        }
        command @ (EngineCommand::AudioMixer(_)
        | EngineCommand::SetFadeToBlackOutput { .. }
        | EngineCommand::SetFadeToBlackOutputDuration { .. }
        | EngineCommand::SetFadeToBlackCurve { .. }) => {
            return audio_mixer::wire_edit_payload(command);
        }
        command @ EngineCommand::SetSafeAreaGuides { .. } => {
            return safe_areas::wire_edit_payload(command);
        }
        command @ EngineCommand::SetScopeMonitor { .. } => {
            return scope_monitor::wire_edit_payload(command);
        }
        command @ EngineCommand::SetDisplayOutput { .. } => {
            return display_output::wire_edit_payload(command);
        }
        command @ EngineCommand::SetLogicalOutput { .. } => {
            return logical_output::wire_edit_payload(command);
        }
        command @ EngineCommand::SetSecondaryMix { .. } => {
            return secondary_mix::wire_edit_payload(command);
        }
        command @ EngineCommand::SetInputVideoDelay { .. } => {
            return input_video_delay::wire_edit_payload(command);
        }
        EngineCommand::SetAliasEffects { input, effects } => {
            return Some(CommandPayload::SetAliasEffects {
                input: WireInputId::from_domain(*input),
                effects: effects
                    .iter()
                    .map(|effect| fm_protocol::WireLayerEffect {
                        name: effect.name.clone(),
                        parameters: effect.parameters.clone(),
                    })
                    .collect(),
            });
        }
        command @ EngineCommand::SetLiveLan(_) => {
            return live_lan::wire_edit_payload(command);
        }
        command @ EngineCommand::Replay(_) => {
            return replay::wire_payload(command);
        }
        command @ EngineCommand::Reel(_) => {
            return reel::wire_payload(command);
        }
        command @ EngineCommand::SetNetworkStream { .. } => {
            return network_stream::wire_edit_payload(command);
        }
        command @ EngineCommand::SetStreamTarget { .. } => {
            return stream_target::wire_edit_payload(command);
        }
        command @ EngineCommand::SetCaptureSettings { .. } => {
            return capture::wire_edit_payload(command);
        }
        command @ EngineCommand::SetCueList { .. } => {
            return cue::wire_edit_payload(command);
        }
        command @ EngineCommand::SetScript { .. } => {
            return script::wire_edit_payload(command);
        }
        command @ EngineCommand::SetShortcut { .. } => {
            return shortcut::wire_edit_payload(command);
        }
        EngineCommand::MediaList(command) => media_list::wire_payload(command),
        _ => return None,
    })
}

fn wire_overlay_channel(channel: OverlayChannelId) -> WireOverlayChannelId {
    WireOverlayChannelId::new(channel.number()).expect("domain overlay channels are bounded")
}

/// Projects the engine's session undo/redo history onto the wire summary.
fn protocol_edit_history(engine: &Engine) -> EditHistoryStatus {
    let depth = |count: usize| {
        u16::try_from(count)
            .unwrap_or(u16::MAX)
            .min(fm_protocol::MAX_EDIT_HISTORY_DEPTH)
    };
    let undo = engine.undo_entries();
    let redo = engine.redo_entries();
    EditHistoryStatus {
        undo_depth: depth(undo.len()),
        next_undo: undo.last().map(|entry| entry.edit().get()),
        redo_depth: depth(redo.len()),
        next_redo: redo.last().map(|entry| entry.edit().get()),
    }
}

/// Projects the engaged padlocks onto the wire status, inputs ascending.
fn protocol_edit_locks(engine: &Engine) -> EditLockStatus {
    EditLockStatus {
        project: engine.show().is_project_locked(),
        inputs: engine
            .show()
            .locked_inputs()
            .iter()
            .copied()
            .map(WireInputId::from_domain)
            .collect(),
    }
}

fn protocol_edit_lock_scope(scope: EngineEditLockScope) -> EditLockScope {
    match scope {
        EngineEditLockScope::Project => EditLockScope::Project,
        EngineEditLockScope::Input(input) => EditLockScope::Input(WireInputId::from_domain(input)),
    }
}

fn domain_recorder_slot(recorder: WireRecorderSlot) -> RecorderSlot {
    RecorderSlot::new(recorder.get()).expect("wire recorder slots are bounded")
}

fn wire_recorder_slot(recorder: RecorderSlot) -> WireRecorderSlot {
    WireRecorderSlot::new(recorder.get()).expect("domain recorder slots are bounded")
}

fn domain_stream_target(target: WireStreamTargetId) -> StreamTargetId {
    StreamTargetId::from_non_zero(target.get())
}

fn stinger_engine_command(payload: &CommandPayload) -> EngineCommand {
    match payload {
        CommandPayload::Stinger {
            slot,
            duration_frames,
        } => EngineCommand::Stinger {
            slot: StingerSlotId::new(slot.number()).expect("wire Stinger slots are bounded"),
            duration_frames: *duration_frames,
        },
        CommandPayload::ConfigureStinger {
            slot,
            media_input,
            preload,
            cut_point_frames,
            audio_policy,
            missing_media_fallback,
        } => EngineCommand::ConfigureStinger {
            slot: StingerSlotId::new(slot.number()).expect("wire Stinger slots are bounded"),
            descriptor: StingerDescriptor::new(
                media_input.to_domain(),
                *preload,
                *cut_point_frames,
                match audio_policy {
                    ProtocolStingerAudioPolicy::Muted => StingerAudioPolicy::Muted,
                    ProtocolStingerAudioPolicy::StingerOnly => StingerAudioPolicy::StingerOnly,
                    ProtocolStingerAudioPolicy::MixWithProgram => {
                        StingerAudioPolicy::MixWithProgram
                    }
                },
                match missing_media_fallback {
                    ProtocolStingerFallback::Cut => MissingMediaFallback::Cut,
                    ProtocolStingerFallback::Fade => MissingMediaFallback::Fade,
                    ProtocolStingerFallback::KeepProgram => MissingMediaFallback::KeepProgram,
                },
            ),
        },
        CommandPayload::RemoveStinger { slot } => EngineCommand::RemoveStinger {
            slot: StingerSlotId::new(slot.number()).expect("wire Stinger slots are bounded"),
        },
        _ => unreachable!("only Stinger commands are delegated"),
    }
}

fn overlay_engine_command(payload: &CommandPayload) -> EngineCommand {
    match payload {
        CommandPayload::TakeOverlay { channel, source } => EngineCommand::TakeOverlay {
            channel: domain_overlay_channel(*channel),
            source: source.to_domain(),
        },
        CommandPayload::UpdateOverlay { channel, source } => EngineCommand::UpdateOverlay {
            channel: domain_overlay_channel(*channel),
            source: source.to_domain(),
        },
        CommandPayload::OverlayOff { channel } => EngineCommand::OverlayOff {
            channel: domain_overlay_channel(*channel),
        },
        CommandPayload::SetOverlayOutputInclusion {
            channel,
            output,
            included,
        } => EngineCommand::SetOverlayOutputInclusion {
            channel: domain_overlay_channel(*channel),
            output: output.to_domain(),
            included: *included,
        },
        CommandPayload::ConfigureOverlayTransition {
            channel,
            transition,
            duration_frames,
        } => EngineCommand::ConfigureOverlayTransition {
            channel: domain_overlay_channel(*channel),
            transition: transition::domain_overlay_transition(*transition),
            duration_frames: *duration_frames,
        },
        CommandPayload::ConfigureOverlayAppearance {
            channel,
            position,
            border,
        } => EngineCommand::ConfigureOverlayAppearance {
            channel: domain_overlay_channel(*channel),
            position: match position {
                ProtocolOverlayPosition::FullFrame => SwitcherOverlayPosition::FullFrame,
                ProtocolOverlayPosition::TopLeft => SwitcherOverlayPosition::TopLeft,
                ProtocolOverlayPosition::TopRight => SwitcherOverlayPosition::TopRight,
                ProtocolOverlayPosition::BottomLeft => SwitcherOverlayPosition::BottomLeft,
                ProtocolOverlayPosition::BottomRight => SwitcherOverlayPosition::BottomRight,
            },
            border: match border {
                ProtocolOverlayBorder::None => SwitcherOverlayBorder::None,
                ProtocolOverlayBorder::ThinWhite => SwitcherOverlayBorder::ThinWhite,
                ProtocolOverlayBorder::ThickWhite => SwitcherOverlayBorder::ThickWhite,
            },
        },
        CommandPayload::QueueOverlay { channel, source } => EngineCommand::QueueOverlay {
            channel: domain_overlay_channel(*channel),
            source: source.to_domain(),
        },
        CommandPayload::TakeNextOverlay { channel } => EngineCommand::TakeNextOverlay {
            channel: domain_overlay_channel(*channel),
        },
        _ => unreachable!("only overlay commands are delegated"),
    }
}

fn domain_overlay_channel(channel: WireOverlayChannelId) -> OverlayChannelId {
    OverlayChannelId::new(channel.number()).expect("wire overlay channels are bounded")
}

const fn is_program_transition(command: &EngineCommand) -> bool {
    matches!(
        command,
        EngineCommand::Fade { .. }
            | EngineCommand::AlphaFade { .. }
            | EngineCommand::Slide { .. }
            | EngineCommand::Zoom { .. }
            | EngineCommand::Transition { .. }
            | EngineCommand::Stinger { .. }
            | EngineCommand::Wipe { .. }
            // A playlist operation may take an entry to Program with a
            // transition; it is realized once the realized switcher matches
            // the desired one, which is immediate when it cut or took nothing.
            | EngineCommand::PlaylistControl(_)
            | EngineCommand::PlaylistAdvance { .. }
            // A cue may take Program with a transition too.
            | EngineCommand::CueControl { .. }
            | EngineCommand::CueAdvance { .. }
            // So may a script run.
            | EngineCommand::RunScript { .. }
            // And a fired shortcut (RC-004).
            | EngineCommand::FireShortcut { .. }
    )
}

fn engine_manual_position(
    position: fm_protocol::ManualTransitionPosition,
) -> EngineManualTransitionPosition {
    EngineManualTransitionPosition::new(position.basis_points())
        .expect("protocol manual position is bounded")
}

fn command_result(receipt: &CommandReceipt<EngineAcceptance>) -> CommandResult {
    match receipt {
        CommandReceipt::Accepted {
            command_id,
            acceptance,
        } => CommandResult::Accepted {
            id: command_id.as_str().to_owned(),
            revision: acceptance.revision.get(),
            scheduled_frame: Some(acceptance.result.target_frame.get()),
        },
        CommandReceipt::Rejected {
            command_id,
            rejection,
        } => CommandResult::Rejected {
            id: command_id.as_str().to_owned(),
            code: rejection.rejection.code.as_str().to_owned(),
            message: rejection.rejection.message.clone(),
            fields: rejection
                .rejection
                .fields
                .iter()
                .map(|field| FieldIssue {
                    field: field.field.clone(),
                    code: field.code.clone(),
                    message: field.message.clone(),
                })
                .collect(),
            current_revision: rejection.current_revision.get(),
            retryable: rejection.rejection.retryable,
            reason: rejection.rejection.reason.clone(),
        },
    }
}

fn engine_submission(
    identity: &EngineIdentity,
    idempotency_key: IdempotencyKey,
    engine: &Engine,
    paged_sources: &BTreeMap<InputId, paged::PagedSource>,
    lengths: &media_list::MediaListLengths,
    outcome: &EngineCommandOutcome,
) -> CommandSubmission {
    let result = command_result(&outcome.receipt);
    let events = if !outcome.replayed && outcome.receipt.accepted().is_some() {
        vec![EventMessage {
            cursor: EventCursor {
                engine: identity.clone(),
                revision: engine.revision().get(),
            },
            payload: accepted_event_payload(engine, paged_sources, lengths, outcome),
            edit_history: protocol_edit_history(engine),
        }]
    } else {
        Vec::new()
    };
    let accepted = if !outcome.replayed && outcome.receipt.accepted().is_some() {
        Some(AcceptedOutcome {
            idempotency_key,
            receipt: outcome.receipt.clone(),
            events: outcome.events.clone(),
        })
    } else {
        None
    };
    CommandSubmission {
        output: ResultBeforeEvents { result, events },
        replayed: outcome.replayed,
        accepted,
        subscriber_failures: Vec::new(),
    }
}

#[allow(clippy::too_many_lines)]
fn accepted_event_payload(
    engine: &Engine,
    paged_sources: &BTreeMap<InputId, paged::PagedSource>,
    lengths: &media_list::MediaListLengths,
    outcome: &EngineCommandOutcome,
) -> EventPayload {
    if let Some(payload) = outcome.events.iter().find_map(|event| {
        let EngineEvent::PagedChanged { input, navigation } = &event.payload else {
            return None;
        };
        paged::paged_changed(engine, paged_sources, *input, *navigation)
    }) {
        return payload;
    }
    if let Some(payload) = outcome.events.iter().find_map(|event| {
        let EngineEvent::CueListChanged {
            list,
            frame,
            edit,
            fired,
            title_texts,
            applied,
            scripts,
            ..
        } = &event.payload
        else {
            return None;
        };
        Some(if *edit {
            cue::cue_list_changed(engine, *list)
        } else {
            cue::cue_run_changed(
                engine,
                &cue::CueRun {
                    list: *list,
                    frame: *frame,
                    fired,
                    title_texts,
                    applied,
                    scripts,
                },
            )
        })
    }) {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EngineEvent::ScriptChanged { script } => Some(script::script_changed(engine, *script)),
            EngineEvent::ShortcutChanged { shortcut } => {
                Some(shortcut::shortcut_changed(engine, *shortcut))
            }
            EngineEvent::ShortcutFired {
                shortcut,
                frame,
                actions,
                title_texts,
                applied,
                scripts,
            } => Some(shortcut::shortcut_fired(
                engine,
                &shortcut::ShortcutFire {
                    shortcut: *shortcut,
                    frame: *frame,
                    actions: *actions,
                    title_texts,
                    applied,
                    scripts,
                },
            )),
            EngineEvent::MediaListChanged {
                input,
                frame,
                operation,
            } => media_list::media_list_changed(engine, lengths, *input, *frame, operation),
            EngineEvent::ScriptRunChanged { script, frame } => {
                Some(script::script_run_changed(engine, *script, *frame))
            }
            EngineEvent::ScriptRunsStopped { scripts, frame } => {
                Some(script::script_runs_stopped(*frame, scripts))
            }
            EngineEvent::ScriptRan {
                script,
                frame,
                actions,
                instructions,
                title_texts,
                applied,
            } => Some(script::script_ran(
                engine,
                &script::ScriptRun {
                    script: *script,
                    frame: *frame,
                    actions: *actions,
                    instructions: *instructions,
                    title_texts,
                    applied,
                },
            )),
            _ => None,
        })
    {
        return payload;
    }
    // A field save and a title take both publish the title's complete values
    // with the desired overlays. The engine reports a take as a desired
    // switcher change (one event per command); its values and field revision
    // are read back from the post-command show. A title off-air changes only
    // the overlays and publishes `desired_switcher` exactly like
    // `overlay_off`.
    if let Some(input) = outcome
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EngineEvent::TitleFieldsChanged { input, .. }
            | EngineEvent::DesiredSwitcherChanged(EngineCommand::TakeTitle { input, .. }) => {
                Some(*input)
            }
            _ => None,
        })
    {
        return title_changed(engine, input);
    }
    if let Some(edit) = outcome.events.iter().find_map(|event| {
        let EngineEvent::GradingChanged(edit) = &event.payload else {
            return None;
        };
        Some(edit)
    }) {
        return grade::grade_changed(engine, edit);
    }
    if let Some(payload) = outcome.events.iter().find_map(|event| {
        let EngineEvent::PageNavigated {
            input,
            frame,
            navigation,
        } = &event.payload
        else {
            return None;
        };
        Some(EventPayload::PageNavigated {
            input: WireInputId::from_domain(*input),
            frame: *frame,
            navigation: *navigation,
        })
    }) {
        return payload;
    }
    if let Some((input, frame, operation)) = outcome.events.iter().find_map(|event| {
        let EngineEvent::MediaChanged {
            input,
            frame,
            operation,
        } = &event.payload
        else {
            return None;
        };
        Some((*input, *frame, *operation))
    }) {
        return media::media_changed(engine, input, frame, operation);
    }
    if let Some(payload) = outcome.events.iter().find_map(|event| {
        let EngineEvent::InputLifecycleChanged {
            edit,
            added,
            refused,
        } = &event.payload
        else {
            return None;
        };
        Some(input_lifecycle::lifecycle_changed(edit, added, refused))
    }) {
        return payload;
    }
    if let Some(edit) = outcome.events.iter().find_map(|event| {
        let EngineEvent::SceneLayoutChanged(edit) = &event.payload else {
            return None;
        };
        Some(edit)
    }) {
        return scene_layer::scene_layout_changed(engine, edit);
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| scene_flatten::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| audio_mixer::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| safe_areas::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| scope_monitor::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| display_output::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| logical_output::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| secondary_mix::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| input_video_delay::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| input_freeze::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| live_lan::changed(&event.payload))
    {
        return payload;
    }
    if let Some(settings) = outcome
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EngineEvent::AlertRulesChanged(settings) => Some(settings),
            _ => None,
        })
    {
        return EventPayload::AlertRulesChanged(settings.clone());
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| replay::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| reel::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| network_stream::changed(&event.payload))
    {
        return payload;
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| capture::changed(&event.payload))
    {
        return payload;
    }
    if let Some(slot) = outcome.events.iter().find_map(|event| {
        let EngineEvent::TransitionFavoriteChanged { slot } = &event.payload else {
            return None;
        };
        Some(*slot)
    }) {
        return transition::favorite_changed(engine, slot);
    }
    if let Some(edit) = outcome.events.iter().find_map(|event| {
        let EngineEvent::AnimationPresetsChanged(edit) = &event.payload else {
            return None;
        };
        Some(edit)
    }) {
        return animation_preset::animation_preset_changed(engine, edit);
    }
    if let Some(input) = outcome.events.iter().find_map(|event| {
        let EngineEvent::TitleAnimationChanged { input } = &event.payload else {
            return None;
        };
        Some(*input)
    }) {
        return title_animation::title_animation_changed(engine, input);
    }
    if let Some(input) = outcome.events.iter().find_map(|event| {
        let EngineEvent::TitleExposureChanged { input } = &event.payload else {
            return None;
        };
        Some(*input)
    }) {
        return title_animation::title_exposure_changed(engine, input);
    }
    if let Some(input) = outcome.events.iter().find_map(|event| {
        let EngineEvent::SceneAnimationChanged { input } = &event.payload else {
            return None;
        };
        Some(*input)
    }) {
        return scene_animation::scene_animation_changed(engine, input);
    }
    if let Some(frame) = outcome.events.iter().find_map(|event| {
        let EngineEvent::PlaylistChanged { frame, .. } = &event.payload else {
            return None;
        };
        Some(*frame)
    }) {
        return playlist::playlist_changed(engine, frame);
    }
    if let Some((scope, locked)) = outcome.events.iter().find_map(|event| {
        let EngineEvent::EditLockChanged { scope, locked } = &event.payload else {
            return None;
        };
        Some((*scope, *locked))
    }) {
        return EventPayload::EditLockChanged {
            scope: protocol_edit_lock_scope(scope),
            locked,
        };
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| stream_target::changed(&event.payload))
    {
        return payload;
    }
    let streams_changed = outcome
        .events
        .iter()
        .any(|event| matches!(&event.payload, EngineEvent::StreamsChanged { .. }));
    if streams_changed {
        return EventPayload::StreamsChanged {
            streams: protocol_streams(engine),
        };
    }
    if let Some((recorder, active)) = outcome.events.iter().find_map(|event| {
        let EngineEvent::RecordingChanged { recorder, active } = &event.payload else {
            return None;
        };
        Some((*recorder, *active))
    }) {
        return EventPayload::RecordingChanged {
            recorder: wire_recorder_slot(recorder),
            active,
        };
    }
    if let Some((input, name)) = outcome.events.iter().find_map(|event| {
        let EngineEvent::InputRenamed { input, name } = &event.payload else {
            return None;
        };
        Some((*input, name))
    }) {
        return EventPayload::InputRenamed {
            input: WireInputId::from_domain(input),
            name: name.clone(),
        };
    }
    if let Some(payload) = outcome
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EngineEvent::InputAdded {
                input,
                name,
                source,
            } => Some(EventPayload::InputAdded {
                input: WireInputId::from_domain(*input),
                name: name.clone(),
                // The event reports a network stream's URL redacted.
                network_stream: match source {
                    EngineInputSource::NetworkStream(config) => Some(Box::new(config.redacted())),
                    _ => None,
                },
                capture: match source {
                    EngineInputSource::Capture(config) => Some(config.clone()),
                    _ => None,
                },
                system_audio: match source {
                    EngineInputSource::SystemAudio(config) => Some(config.clone()),
                    _ => None,
                },
                still: match source {
                    EngineInputSource::Image(config) => Some(Box::new(
                        fm_protocol::WireStillSource::Image((**config).clone()),
                    )),
                    EngineInputSource::Slideshow(config) => Some(Box::new(
                        fm_protocol::WireStillSource::Slideshow((**config).clone()),
                    )),
                    _ => None,
                },
                screen_capture: match source {
                    EngineInputSource::ScreenCapture(config) => Some(config.clone()),
                    _ => None,
                },
            }),
            EngineEvent::InputRemoved { input } => Some(EventPayload::InputRemoved {
                input: WireInputId::from_domain(*input),
            }),
            _ => None,
        })
    {
        return payload;
    }
    let input_order_changed = outcome.events.iter().find_map(|event| {
        let EngineEvent::InputOrderChanged { inputs } = &event.payload else {
            return None;
        };
        Some(EventPayload::InputOrderChanged {
            inputs: inputs
                .iter()
                .copied()
                .map(WireInputId::from_domain)
                .collect(),
        })
    });
    let stinger_slots_changed = outcome.events.iter().any(|event| {
        matches!(
            &event.payload,
            EngineEvent::DesiredSwitcherChanged(
                EngineCommand::ConfigureStinger { .. } | EngineCommand::RemoveStinger { .. }
            )
        )
    });
    let program = WireInputId::from_domain(engine.show().desired_switcher().program());
    let preview = WireInputId::from_domain(engine.show().desired_switcher().preview());
    let manual_transition = protocol_manual_status(engine.desired_manual_transition());
    let fade_to_black = protocol_fade_to_black_state(engine.desired_fade_to_black());
    let overlays = protocol_overlays(engine.show().desired_switcher().overlays());
    let input_audio_strips = protocol_input_audio_strips(engine);
    if stinger_slots_changed {
        EventPayload::StingerSlotsChanged {
            program,
            preview,
            manual_transition,
            fade_to_black,
            stingers: protocol_desired_stingers(engine),
            overlays,
            input_audio_strips,
        }
    } else if let Some(payload) = input_order_changed {
        payload
    } else {
        EventPayload::DesiredSwitcher {
            program,
            preview,
            manual_transition,
            fade_to_black,
            overlays,
            input_audio_strips,
        }
    }
}

fn project_engine(engine: &Engine, ticks: u64) -> Result<EngineSnapshot, EngineError> {
    let mut projected = engine.clone();
    for _ in 0..ticks {
        projected.tick()?;
    }
    projected.snapshot().map_err(EngineError::from)
}

#[allow(clippy::too_many_arguments)] // the engine plus each runtime status the snapshot shows
#[allow(clippy::too_many_lines)] // one arm per protocol field
fn snapshot_record(
    engine: &Engine,
    identity: &EngineIdentity,
    offline: &BTreeMap<InputId, fm_protocol::InputOfflineReason>,
    display_states: &BTreeMap<fm_protocol::DisplayOutputSlot, fm_protocol::WireDisplayOutputState>,
    network_states: &BTreeMap<InputId, fm_protocol::NetworkStreamStatus>,
    capture_states: &BTreeMap<InputId, fm_protocol::CaptureStatus>,
    system_audio_states: &BTreeMap<InputId, fm_protocol::SystemAudioStatus>,
    screen_capture_states: &BTreeMap<InputId, fm_protocol::ScreenCaptureStatus>,
    live_lan_status: &fm_protocol::LiveLanStatus,
    transitions_in_flight: Vec<u64>,
) -> SnapshotRecord {
    let snapshot = SnapshotMessage {
        engine: identity.clone(),
        revision: engine.revision().get(),
        show_name: engine.show().name().to_owned(),
        production_clocks: engine
            .show()
            .production_clocks()
            .iter()
            .map(|clock| clock.name.clone())
            .collect(),
        inputs: engine
            .show()
            .inputs()
            .iter()
            .copied()
            .zip(engine.show().input_names().iter().cloned())
            .map(|(input, name)| InputStatus {
                input: WireInputId::from_domain(input),
                name,
                lifecycle: input_lifecycle::wire_lifecycle(engine.show(), input, offline),
            })
            .collect(),
        outputs: engine
            .show()
            .outputs()
            .iter()
            .map(|(output, name)| OutputStatus {
                output: WireOutputId::from_domain(*output),
                name: name.clone(),
                aux_bus: engine.show().output_aux_bus(*output),
                mix_minus: engine
                    .show()
                    .output_mix_minus_input(*output)
                    .map(WireInputId::from_domain),
            })
            .collect(),
        input_audio_strips: protocol_input_audio_strips(engine),
        desired_program: WireInputId::from_domain(engine.show().desired_switcher().program()),
        desired_preview: WireInputId::from_domain(engine.show().desired_switcher().preview()),
        realized_program: WireInputId::from_domain(engine.realized_switcher().program()),
        realized_preview: WireInputId::from_domain(engine.realized_switcher().preview()),
        desired_manual_transition: protocol_manual_status(engine.desired_manual_transition()),
        realized_manual_transition: protocol_manual_status(engine.realized_manual_transition()),
        desired_fade_to_black: protocol_fade_to_black_state(engine.desired_fade_to_black()),
        realized_fade_to_black: protocol_fade_to_black_state(engine.realized_fade_to_black()),
        stingers: protocol_stingers(engine),
        streams: protocol_streams(engine),
        recordings: RecorderSlot::ALL
            .into_iter()
            .map(|recorder| RecordingStatus {
                recorder: wire_recorder_slot(recorder),
                desired_active: engine.show().desired_switcher().recording_desired(recorder),
            })
            .collect(),
        desired_overlays: protocol_overlays(engine.show().desired_switcher().overlays()),
        realized_overlays: protocol_overlays(engine.realized_switcher().overlays()),
        edit_locks: protocol_edit_locks(engine),
        edit_history: protocol_edit_history(engine),
        titles: engine
            .show()
            .titles()
            .iter()
            .map(|(input, title)| TitleSummary {
                input: WireInputId::from_domain(*input),
                field_revision: title.fields.revision(),
            })
            .collect(),
        scenes: scene_animation::snapshot_scenes(engine),
        layout_scenes: scene_animation::snapshot_layout_scenes(engine),
        frame_rate: engine.frame_rate(),
        playlist_follows: playlist::playlist_follows(engine),
        grade_states: grade::grade_state_count(engine),
        animation_preset_states: animation_preset::animation_preset_state_count(engine),
        transition_favorites: transition::wire_favorites(engine),
        media_states: media::media_state_count(engine),
        paged_states: paged::paged_state_count(engine),
        cue_list_states: cue::cue_list_state_count(engine),
        script_states: script::script_state_count(engine),
        shortcut_states: shortcut::shortcut_state_count(engine),
        still_states: still::still_state_count(engine),
        media_list_states: media_list::media_list_state_count(engine),
        input_categories: input_lifecycle::wire_categories(engine.show()),
        audio_mixer: audio_mixer::wire_status(engine.show()),
        fade_to_black_excluded_outputs: audio_mixer::wire_excluded_outputs(engine.show()),
        fade_to_black_output_durations: audio_mixer::wire_output_durations(engine.show()),
        fade_to_black_curve: engine.show().desired_switcher().fade_to_black_curve(),
        safe_area_guides: safe_areas::wire(engine.show().safe_area_guides()),
        scope_monitor: scope_monitor::wire(engine.show().scope_monitor()),
        logical_outputs: logical_output::wire_entries(engine.show()),
        secondary_mixes: secondary_mix::wire_entries(engine.show()),
        input_video_delays: input_video_delay::wire_entries(engine.show()),
        frozen_inputs: input_freeze::wire_entries(engine.show()),
        secondary_mix_states: secondary_mix::wire_states(engine.secondary_mix_frame()),
        display_outputs: display_output::wire_entries(engine.show()),
        display_output_states: display_output::wire_states(engine.show(), display_states),
        network_streams: network_stream::wire_entries(engine.show(), network_states),
        capture_inputs: capture::wire_entries(engine.show(), capture_states),
        system_audio_inputs: system_audio::wire_entries(engine.show(), system_audio_states),
        screen_capture_inputs: screen_capture::wire_entries(engine.show(), screen_capture_states),
        stream_targets: stream_target::wire_entries(engine.show()),
        live_lan: live_lan::wire_entry(engine.show()),
        live_lan_status: live_lan::wire_status(engine.show(), live_lan_status),
        alert_rules: engine.show().alert_rules().to_vec(),
        transitions_in_flight,
    };

    SnapshotRecord {
        cursor: EventCursor {
            engine: identity.clone(),
            revision: snapshot.revision,
        },
        snapshot,
    }
}

fn protocol_input_audio_strips(engine: &Engine) -> Vec<InputAudioStripStatus> {
    engine
        .show()
        .input_audio_strips()
        .iter()
        .map(|(&input, &state)| InputAudioStripStatus {
            input: WireInputId::from_domain(input),
            gain_millidb: state.gain_millidb,
            balance_basis_points: state.balance_basis_points,
            pan_basis_points: state.pan_basis_points,
            group: engine
                .show()
                .input_audio_group(input)
                .map(fm_model::AudioGroupNumber::get),
            muted: state.muted,
            soloed: state.soloed,
            follow_video: state.follow_video,
            delay_samples: state.delay_samples,
            sends: state.sends,
        })
        .collect()
}

fn protocol_overlays(overlays: &[OverlayChannelState; 8]) -> Vec<OverlayStatus> {
    overlays
        .iter()
        .enumerate()
        .map(|(index, overlay)| OverlayStatus {
            channel: WireOverlayChannelId::new(
                u8::try_from(index + 1).expect("overlay channel index fits u8"),
            )
            .expect("overlay channel index is bounded"),
            source: overlay.source().map(WireInputId::from_domain),
            active: overlay.is_active(),
            opacity: overlay.opacity(),
            transition: transition::wire_overlay_transition(overlay.transition()),
            duration_frames: overlay.duration_frames(),
            position: protocol_overlay_position(overlay.position()),
            border: protocol_overlay_border(overlay.border()),
            queued_sources: overlay
                .queued_sources()
                .iter()
                .copied()
                .map(WireInputId::from_domain)
                .collect(),
            included_outputs: overlay
                .included_outputs()
                .iter()
                .copied()
                .map(WireOutputId::from_domain)
                .collect(),
        })
        .collect()
}

const fn protocol_overlay_position(position: SwitcherOverlayPosition) -> ProtocolOverlayPosition {
    match position {
        SwitcherOverlayPosition::FullFrame => ProtocolOverlayPosition::FullFrame,
        SwitcherOverlayPosition::TopLeft => ProtocolOverlayPosition::TopLeft,
        SwitcherOverlayPosition::TopRight => ProtocolOverlayPosition::TopRight,
        SwitcherOverlayPosition::BottomLeft => ProtocolOverlayPosition::BottomLeft,
        SwitcherOverlayPosition::BottomRight => ProtocolOverlayPosition::BottomRight,
    }
}

const fn protocol_overlay_border(border: SwitcherOverlayBorder) -> ProtocolOverlayBorder {
    match border {
        SwitcherOverlayBorder::None => ProtocolOverlayBorder::None,
        SwitcherOverlayBorder::ThinWhite => ProtocolOverlayBorder::ThinWhite,
        SwitcherOverlayBorder::ThickWhite => ProtocolOverlayBorder::ThickWhite,
    }
}

fn protocol_stingers(engine: &Engine) -> Vec<StingerStatus> {
    engine
        .show()
        .desired_switcher()
        .stingers()
        .iter()
        .enumerate()
        .filter_map(|(index, desired)| {
            let descriptor = desired.descriptor()?;
            let slot = StingerSlotId::from_index(index).expect("Stinger array index is bounded");
            let realized = engine.realized_switcher().stinger(slot);
            Some(protocol_stinger_status(
                slot,
                descriptor,
                if realized.descriptor() == Some(descriptor) {
                    realized.preload_state()
                } else {
                    StingerPreloadState::NotRequested
                },
            ))
        })
        .collect()
}

fn protocol_stinger_status(
    slot: StingerSlotId,
    descriptor: &StingerDescriptor,
    readiness: StingerPreloadState,
) -> StingerStatus {
    StingerStatus {
        slot: WireStingerSlotId::new(slot.number()).expect("domain Stinger slot is bounded"),
        media_input: WireInputId::from_domain(descriptor.media_input),
        preload: descriptor.preload,
        cut_point_frames: descriptor.cut_point_frames,
        audio_policy: match descriptor.audio_policy {
            StingerAudioPolicy::Muted => ProtocolStingerAudioPolicy::Muted,
            StingerAudioPolicy::StingerOnly => ProtocolStingerAudioPolicy::StingerOnly,
            StingerAudioPolicy::MixWithProgram => ProtocolStingerAudioPolicy::MixWithProgram,
        },
        missing_media_fallback: match descriptor.missing_media_fallback {
            MissingMediaFallback::Cut => ProtocolStingerFallback::Cut,
            MissingMediaFallback::Fade => ProtocolStingerFallback::Fade,
            MissingMediaFallback::KeepProgram => ProtocolStingerFallback::KeepProgram,
        },
        readiness: match readiness {
            StingerPreloadState::NotRequested => StingerReadiness::NotRequested,
            StingerPreloadState::Ready => StingerReadiness::Ready,
            StingerPreloadState::Missing => StingerReadiness::Missing,
        },
    }
}

fn protocol_desired_stingers(engine: &Engine) -> Vec<StingerStatus> {
    engine
        .show()
        .desired_switcher()
        .stingers()
        .iter()
        .enumerate()
        .filter_map(|(index, desired)| {
            let descriptor = desired.descriptor()?;
            let slot = StingerSlotId::from_index(index).expect("Stinger array index is bounded");
            Some(protocol_stinger_status(
                slot,
                descriptor,
                desired.preload_state(),
            ))
        })
        .collect()
}

fn protocol_streams(engine: &Engine) -> Vec<StreamStatus> {
    let desired = engine.show().desired_switcher();
    desired
        .streams()
        .iter()
        .map(|stream| StreamStatus {
            target: WireStreamTargetId::new(stream.id().get()),
            name: stream.name().to_owned(),
            desired_running: desired
                .stream_running(stream.id())
                .expect("inventoried stream has a desired flag"),
            realized: StreamRealizedState::Stopped,
            detail: None,
        })
        .collect()
}

fn protocol_manual_status(state: Option<EngineManualTransitionState>) -> ManualTransitionStatus {
    let Some(state) = state else {
        return ManualTransitionStatus::Inactive;
    };
    ManualTransitionStatus::Active(ManualTransitionState {
        kind: wire_manual_kind(state.kind),
        from: WireInputId::from_domain(state.from),
        to: WireInputId::from_domain(state.to),
        interval_start: ManualTransitionPosition::new(state.interval_start.basis_points())
            .expect("engine manual transition positions are bounded"),
        position: ManualTransitionPosition::new(state.position.basis_points())
            .expect("engine manual transition positions are bounded"),
    })
}

/// The engine kind of a wire manual transition kind (SW-004).
///
/// # Panics
///
/// Never: wire and domain Stinger slots are both 1 through 8.
#[must_use]
pub fn engine_manual_kind(kind: ManualTransitionKind) -> EngineManualTransitionKind {
    match kind {
        ManualTransitionKind::Fade => EngineManualTransitionKind::Fade,
        ManualTransitionKind::Wipe => EngineManualTransitionKind::Wipe,
        ManualTransitionKind::AlphaFade => EngineManualTransitionKind::AlphaFade,
        ManualTransitionKind::Slide => EngineManualTransitionKind::Slide,
        ManualTransitionKind::VerticalWipe => EngineManualTransitionKind::VerticalWipe,
        ManualTransitionKind::VerticalSlide => EngineManualTransitionKind::VerticalSlide,
        ManualTransitionKind::Zoom => EngineManualTransitionKind::Zoom,
        ManualTransitionKind::Fly => EngineManualTransitionKind::Fly,
        ManualTransitionKind::FlyRotate => EngineManualTransitionKind::FlyRotate,
        ManualTransitionKind::Cube => EngineManualTransitionKind::Cube,
        ManualTransitionKind::CubeZoom => EngineManualTransitionKind::CubeZoom,
        ManualTransitionKind::CrossZoom => EngineManualTransitionKind::CrossZoom,
        ManualTransitionKind::Merge => EngineManualTransitionKind::Merge,
        ManualTransitionKind::Stinger {
            slot,
            duration_frames,
        } => EngineManualTransitionKind::Stinger {
            slot: StingerSlotId::new(slot.number()).expect("wire Stinger slots are bounded"),
            duration_frames,
        },
    }
}

/// The wire kind of an engine manual transition kind (SW-004).
///
/// # Panics
///
/// Never: wire and domain Stinger slots are both 1 through 8.
#[must_use]
pub fn wire_manual_kind(kind: EngineManualTransitionKind) -> ManualTransitionKind {
    match kind {
        EngineManualTransitionKind::Fade => ManualTransitionKind::Fade,
        EngineManualTransitionKind::Wipe => ManualTransitionKind::Wipe,
        EngineManualTransitionKind::AlphaFade => ManualTransitionKind::AlphaFade,
        EngineManualTransitionKind::Slide => ManualTransitionKind::Slide,
        EngineManualTransitionKind::VerticalWipe => ManualTransitionKind::VerticalWipe,
        EngineManualTransitionKind::VerticalSlide => ManualTransitionKind::VerticalSlide,
        EngineManualTransitionKind::Zoom => ManualTransitionKind::Zoom,
        EngineManualTransitionKind::Fly => ManualTransitionKind::Fly,
        EngineManualTransitionKind::FlyRotate => ManualTransitionKind::FlyRotate,
        EngineManualTransitionKind::Cube => ManualTransitionKind::Cube,
        EngineManualTransitionKind::CubeZoom => ManualTransitionKind::CubeZoom,
        EngineManualTransitionKind::CrossZoom => ManualTransitionKind::CrossZoom,
        EngineManualTransitionKind::Merge => ManualTransitionKind::Merge,
        EngineManualTransitionKind::Stinger {
            slot,
            duration_frames,
        } => ManualTransitionKind::Stinger {
            slot: WireStingerSlotId::new(slot.number()).expect("domain Stinger slots are bounded"),
            duration_frames,
        },
    }
}

fn wire_clock_status(
    reading: fm_clock::production::ClockReading,
) -> fm_protocol::ProductionClockStatus {
    fm_protocol::ProductionClockStatus {
        name: reading.name.as_str().to_owned(),
        kind: match reading.kind {
            fm_clock::production::ClockKind::Timer => fm_protocol::ProductionClockKind::Timer,
            fm_clock::production::ClockKind::TimeOfDay => {
                fm_protocol::ProductionClockKind::TimeOfDay
            }
            fm_clock::production::ClockKind::MediaRemaining => {
                fm_protocol::ProductionClockKind::MediaRemaining
            }
            fm_clock::production::ClockKind::Session(fm_clock::production::SessionKind::Stream) => {
                fm_protocol::ProductionClockKind::Stream
            }
            fm_clock::production::ClockKind::Session(
                fm_clock::production::SessionKind::Recording,
            ) => fm_protocol::ProductionClockKind::Recording,
            fm_clock::production::ClockKind::Session(fm_clock::production::SessionKind::Replay) => {
                fm_protocol::ProductionClockKind::Replay
            }
            fm_clock::production::ClockKind::Session(
                fm_clock::production::SessionKind::MultiCorder,
            ) => fm_protocol::ProductionClockKind::MultiCorder,
            fm_clock::production::ClockKind::Session(
                fm_clock::production::SessionKind::External,
            ) => fm_protocol::ProductionClockKind::External,
        },
        state: match reading.state {
            fm_clock::production::ReadingState::Idle => fm_protocol::ProductionClockState::Idle,
            fm_clock::production::ReadingState::Running => {
                fm_protocol::ProductionClockState::Running
            }
            fm_clock::production::ReadingState::Paused => fm_protocol::ProductionClockState::Paused,
            fm_clock::production::ReadingState::Expired => {
                fm_protocol::ProductionClockState::Expired
            }
            fm_clock::production::ReadingState::Stopped => {
                fm_protocol::ProductionClockState::Stopped
            }
            fm_clock::production::ReadingState::Live => fm_protocol::ProductionClockState::Live,
            fm_clock::production::ReadingState::Unavailable => {
                fm_protocol::ProductionClockState::Unavailable
            }
        },
        text: reading.text,
        value_ms: reading
            .value
            .map(fm_clock::production::ClockValue::as_millis),
        expired: reading.expired,
        zone: reading.zone,
    }
}

fn protocol_fade_to_black_state(state: EngineFadeToBlackState) -> FadeToBlackState {
    FadeToBlackState {
        target_active: state.active,
        position: FadeToBlackPosition::new(
            u16::try_from(state.position.numerator())
                .expect("engine Fade-to-Black positions use a u16 denominator"),
        ),
    }
}

#[cfg(test)]
mod tests;
