//! Studio worker ownership, pending-command queue, state mailbox and
//! reconnect/recovery loop.
//!
//! The presentation shell starts one worker and owns one `StudioRuntime`
//! session. This module converts UI intents to command payloads, publishes
//! latest state through the mailbox, and owns reconnect backoff and recovery
//! publication without naming the UI toolkit.

use std::{
    collections::VecDeque,
    fmt,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError, sync_channel},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use fm_client::{
    Client, ClientError, CommandStatus, CommandUncertainty, DisconnectCause, SessionEvent,
    SyncMode, TcpSessionError,
};
use fm_protocol::{
    CommandPayload, CommandResult, DurableGap, EditLockScope, MonitorTap, StingerAudioPolicy,
    StingerMissingMediaFallback, WireInputId, WireMessage, WireOutputId, WireStreamTargetId,
};
use fm_types::OutputId;
use fm_ui_egui::{
    CatalogueRefusal, CatalogueRequest, CommandRefusalNotice, GradeRefusal, InputAudioStripUpdate,
    InputMoveDirection, PlaylistIntent, ReconnectStatus, StreamAction, StreamGroupAction,
    StudioConnectionStatus, StudioIntent, StudioUiState, TerminalUncertaintyNotice,
};
use fm_ui_model::ClientView;
use fm_ui_model::Refusal;
use fm_ui_model::cue_workflow::{self, CueContext, CueIntent as ModelCueIntent, CueRefusal};
use fm_ui_model::device_workflow;
use fm_ui_model::grade_editor::GradeCommand;
use fm_ui_model::i18n::Msg;
use fm_ui_model::input_workflow::{self, InputIntent, InputRefusal};
use fm_ui_model::mixer::MixerIntent;
use fm_ui_model::output_workflow::{
    OutputIntent, OutputRefusal, PendingOutputState, StreamTargetIntent,
};
use fm_ui_model::overlay_workflow::{self, OverlayIntent, OverlayRefusal};
use fm_ui_model::playback_workflow::{
    self, MediaIntent, MediaListIntent, PageIntent, PlaybackIntent, PlaybackRefusal,
    PlaylistIntent as ModelPlaylistIntent, SlideshowWindowIntent,
};
use fm_ui_model::script_workflow::{
    self, ScriptContext, ScriptIntent as ModelScriptIntent, ScriptRefusal,
};
use fm_ui_model::title_editor::{TitleAccess, title_payload};
use fm_ui_model::title_workflow::{self, TitleIntent, TitleRefusal};

use crate::animation;
use crate::notify::Repaint;
use crate::{ControlTransport, LifecycleState, StudioConfig, StudioRuntime};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(not(test))]
pub(crate) const PEER_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
// Short enough to keep timeout paths quick, yet wide enough that a debug
// build decoding several multi-part monitor frames under parallel-test CPU
// load finishes a command or heartbeat wait well inside it.
#[cfg(test)]
pub(crate) const PEER_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const IO_POLL_INTERVAL: Duration = Duration::from_millis(25);
#[cfg(not(test))]
pub(crate) const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(test)]
pub(crate) const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(25);
/// How often the worker checks the supervised bundle's recorder track
/// documents for an external edit.
pub(crate) const RECORD_TRACK_POLL_INTERVAL: Duration = Duration::from_secs(1);
pub(crate) const REQUEST_CAPACITY: usize = 16;
pub(crate) const DEFERRED_INTENT_CAPACITY: usize = 16;
pub(crate) const STATE_NOTIFICATION_CAPACITY: usize = 1;
pub(crate) const MAX_COMMAND_RECORDS: usize = 8;
pub(crate) const TERMINAL_UNCERTAINTY_CAPACITY: usize = 8;
pub(crate) static NEXT_WORKER_NONCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WorkerRequest {
    Intent(StudioIntent),
    Shutdown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EnqueueError {
    Full,
    Disconnected,
}

impl fmt::Display for EnqueueError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full => formatter.write_str("Studio command queue is full"),
            Self::Disconnected => formatter.write_str("Studio worker is disconnected"),
        }
    }
}

pub(crate) fn try_enqueue(
    sender: &SyncSender<WorkerRequest>,
    request: WorkerRequest,
) -> Result<(), EnqueueError> {
    sender.try_send(request).map_err(|error| match error {
        TrySendError::Full(_) => EnqueueError::Full,
        TrySendError::Disconnected(_) => EnqueueError::Disconnected,
    })
}

#[allow(clippy::too_many_lines)] // one arm per coalescible intent
#[allow(clippy::match_same_arms)] // previews and plugin status have separate latest-wins groups
pub(crate) fn coalesce_adjacent_intent(tail: &mut StudioIntent, incoming: StudioIntent) -> bool {
    // Overlay intents are ordered operator commands; the model policy never
    // merges them.
    if let (Some(mut current), Some(next)) = (
        overlay_intent_from_studio(tail),
        overlay_intent_from_studio(&incoming),
    ) {
        let merged = overlay_workflow::coalesce_adjacent(&mut current, &next);
        if merged {
            *tail = StudioIntent::from(current);
        }
        return merged;
    }
    // Playback commands are ordered; only adjacent identical slideshow
    // listing-window reads collapse in the model policy.
    if let (Some(mut current), Some(next)) = (
        playback_intent_from_studio(tail),
        playback_intent_from_studio(&incoming),
    ) {
        return playback_workflow::coalesce_adjacent(&mut current, &next);
    }
    match (tail, incoming) {
        (StudioIntent::Switching(current), StudioIntent::Switching(incoming)) => {
            fm_ui_model::switching::coalesce_adjacent(current, &incoming)
        }
        (StudioIntent::ManualTransition(current), StudioIntent::ManualTransition(incoming)) => {
            fm_ui_model::manual_transition::coalesce_adjacent(current, &incoming)
        }
        (StudioIntent::FadeToBlack(current), StudioIntent::FadeToBlack(incoming)) => {
            fm_ui_model::fade_to_black::coalesce_adjacent(current, &incoming)
        }
        // Cue and script intents are ordered edits or live controls; the
        // model policy never merges them.
        (StudioIntent::Cue(current), StudioIntent::Cue(incoming)) => {
            let mut tail = model_cue_intent(current.clone());
            let incoming = model_cue_intent(incoming);
            cue_workflow::coalesce_adjacent(&mut tail, &incoming)
        }
        (StudioIntent::Script(current), StudioIntent::Script(incoming)) => {
            let mut tail = model_script_intent(current.clone());
            let incoming = model_script_intent(incoming);
            script_workflow::coalesce_adjacent(&mut tail, &incoming)
        }
        (
            StudioIntent::SetInputAudioStrip {
                input: current_input,
                update: current_update,
            },
            StudioIntent::SetInputAudioStrip { input, update },
        ) => {
            let mut tail = MixerIntent::SetInputAudioStrip {
                input: *current_input,
                update: *current_update,
            };
            let merged = fm_ui_model::mixer::coalesce_adjacent(
                &mut tail,
                &MixerIntent::SetInputAudioStrip { input, update },
            );
            if merged && let MixerIntent::SetInputAudioStrip { update, .. } = tail {
                *current_update = update;
            }
            merged
        }
        // A group fader drag sends the latest level, never a backlog.
        (
            StudioIntent::SetAudioGroupLevel {
                group: current_group,
                gain_millidb: current_gain,
                muted: current_muted,
            },
            StudioIntent::SetAudioGroupLevel {
                group,
                gain_millidb,
                muted,
            },
        ) => {
            let mut tail = MixerIntent::SetAudioGroupLevel {
                group: *current_group,
                gain_millidb: *current_gain,
                muted: *current_muted,
            };
            let merged = fm_ui_model::mixer::coalesce_adjacent(
                &mut tail,
                &MixerIntent::SetAudioGroupLevel {
                    group,
                    gain_millidb,
                    muted,
                },
            );
            if merged
                && let MixerIntent::SetAudioGroupLevel {
                    gain_millidb,
                    muted,
                    ..
                } = tail
            {
                *current_gain = gain_millidb;
                *current_muted = muted;
            }
            merged
        }
        // Monitor, aux-bus level and strip DSP drags are replaceable values:
        // the model owns the exact latest-wins rules and boundaries.
        (StudioIntent::AudioMixer(current), StudioIntent::AudioMixer(incoming)) => {
            let mut tail = MixerIntent::AudioMixer(current.clone());
            let merged = fm_ui_model::mixer::coalesce_adjacent(
                &mut tail,
                &MixerIntent::AudioMixer(incoming),
            );
            if merged && let MixerIntent::AudioMixer(operation) = tail {
                *current = operation;
            }
            merged
        }
        // One queued display inventory or audio-output devices or clock
        // request answers every later one.
        (StudioIntent::RequestDisplayInventory, StudioIntent::RequestDisplayInventory)
        | (StudioIntent::RequestAudioOutputDevices, StudioIntent::RequestAudioOutputDevices)
        | (StudioIntent::RequestClocks, StudioIntent::RequestClocks)
        | (
            StudioIntent::RequestProjectRecovery {
                operation: fm_protocol::ProjectRecoveryOperation::Status,
            },
            StudioIntent::RequestProjectRecovery {
                operation: fm_protocol::ProjectRecoveryOperation::Status,
            },
        )
        | (
            StudioIntent::WebAccess(fm_protocol::WebAccessAction::Status),
            StudioIntent::WebAccess(fm_protocol::WebAccessAction::Status),
        ) => true,
        // Input workflow replaceable values delegate to the model policy:
        // video-delay edits for one input and thumbnail subscription toggles
        // are latest-wins; repeated identical inventory requests collapse.
        (
            StudioIntent::SetInputVideoDelay {
                input: current_input,
                frames: current_frames,
            },
            StudioIntent::SetInputVideoDelay { input, frames },
        ) => {
            let mut current = InputIntent::VideoDelay {
                input: *current_input,
                frames: *current_frames,
            };
            let merged = input_workflow::coalesce_adjacent(
                &mut current,
                &InputIntent::VideoDelay { input, frames },
            );
            if merged && let InputIntent::VideoDelay { frames, .. } = current {
                *current_frames = frames;
            }
            merged
        }
        (
            StudioIntent::InputThumbnails { enabled: current },
            StudioIntent::InputThumbnails { enabled: incoming },
        ) => {
            let mut tail = InputIntent::InputThumbnails { enabled: *current };
            let merged = input_workflow::coalesce_adjacent(
                &mut tail,
                &InputIntent::InputThumbnails { enabled: incoming },
            );
            if merged && let InputIntent::InputThumbnails { enabled } = tail {
                *current = enabled;
            }
            merged
        }
        (StudioIntent::RequestCaptureDevices, StudioIntent::RequestCaptureDevices) => {
            let mut current = InputIntent::RequestCaptureDevices;
            input_workflow::coalesce_adjacent(&mut current, &InputIntent::RequestCaptureDevices)
        }
        (StudioIntent::RequestSystemAudioDevices, StudioIntent::RequestSystemAudioDevices) => {
            let mut current = InputIntent::RequestSystemAudioDevices;
            input_workflow::coalesce_adjacent(&mut current, &InputIntent::RequestSystemAudioDevices)
        }
        (StudioIntent::RequestScreenCaptureTargets, StudioIntent::RequestScreenCaptureTargets) => {
            let mut current = InputIntent::RequestScreenCaptureTargets;
            input_workflow::coalesce_adjacent(
                &mut current,
                &InputIntent::RequestScreenCaptureTargets,
            )
        }
        // Exact title previews are latest-wins through the title model.
        (StudioIntent::TitlePreview(current), StudioIntent::TitlePreview(incoming)) => {
            let mut tail = TitleIntent::TitlePreview(current.clone());
            let merged =
                title_workflow::coalesce_adjacent(&mut tail, &TitleIntent::TitlePreview(incoming));
            if merged && let TitleIntent::TitlePreview(request) = tail {
                *current = request;
            }
            merged
        }
        // Exact previews (title or scene) are latest-wins: a newer request
        // replaces a queued one.
        (
            current @ (StudioIntent::TitlePreview(_)
            | StudioIntent::ScenePreview(_)
            | StudioIntent::ReplayPreview(_)
            | StudioIntent::MultiviewFrame(_)),
            incoming @ (StudioIntent::TitlePreview(_)
            | StudioIntent::ScenePreview(_)
            | StudioIntent::ReplayPreview(_)
            | StudioIntent::MultiviewFrame(_)),
        ) => {
            *current = incoming;
            true
        }
        // A plugin status request is latest-wins on its own: it never
        // replaces a queued preview.
        (
            current @ StudioIntent::AudioPluginStatus(_),
            incoming @ StudioIntent::AudioPluginStatus(_),
        ) => {
            *current = incoming;
            true
        }
        // A newer draft of the same target's grade replaces a queued one:
        // drags send the latest grade, never a backlog.
        (StudioIntent::Grade(current), StudioIntent::Grade(incoming))
            if current.target().is_some() && current.target() == incoming.target() =>
        {
            *current = incoming;
            true
        }
        _ => false,
    }
}

/// Whether a full worker-side FIFO must still keep `intent`. A title
/// command is already pending in the UI's editor, which allows one per
/// title, so title commands are bounded by the title count and are never
/// dropped (a dropped one would leave its title blocked).
pub(crate) const fn exceeds_capacity_allowed(intent: &StudioIntent) -> bool {
    matches!(intent, StudioIntent::Title(_))
}

pub(crate) struct PendingIntents {
    pub(crate) intents: fm_ui_model::command_queue::PendingQueue<StudioIntent>,
}

impl PendingIntents {
    pub(crate) fn new() -> Self {
        Self {
            intents: fm_ui_model::command_queue::PendingQueue::new(REQUEST_CAPACITY),
        }
    }

    pub(crate) fn submit(
        &mut self,
        sender: &SyncSender<WorkerRequest>,
        intent: StudioIntent,
    ) -> Result<(), EnqueueError> {
        if self.intents.is_empty() {
            match try_enqueue(sender, WorkerRequest::Intent(intent.clone())) {
                Ok(()) => return Ok(()),
                Err(EnqueueError::Disconnected) => return Err(EnqueueError::Disconnected),
                Err(EnqueueError::Full) => {}
            }
        }
        self.push(intent)
    }

    pub(crate) fn flush(&mut self, sender: &SyncSender<WorkerRequest>) -> Result<(), EnqueueError> {
        while let Some(intent) = self.intents.front().cloned() {
            match try_enqueue(sender, WorkerRequest::Intent(intent)) {
                Ok(()) => {
                    self.intents.pop_front();
                }
                Err(EnqueueError::Full) => return Ok(()),
                Err(EnqueueError::Disconnected) => return Err(EnqueueError::Disconnected),
            }
        }
        Ok(())
    }

    pub(crate) fn push(&mut self, intent: StudioIntent) -> Result<(), EnqueueError> {
        self.intents
            .push_with(intent, |tail, incoming| {
                coalesce_adjacent_intent(tail, incoming.clone())
            })
            .map_err(|fm_ui_model::command_queue::QueueFull| EnqueueError::Full)
    }

    /// Empties the queue and returns the title requests it held.
    pub(crate) fn clear(&mut self) -> Vec<u64> {
        self.intents
            .drain()
            .filter_map(|intent| intent.title_request())
            .collect()
    }
}

/// Settles the UI state once the worker thread has finished without a
/// requested shutdown. The worker's last publication (such as a startup
/// failure) can land between this frame's mailbox read and the finish check,
/// so it is drained before the mailbox is dropped; otherwise its specific
/// error would be replaced by a generic one.
pub(crate) fn reconcile_finished_worker(
    state: &mut StudioUiState,
    updates: &mut Option<StateUpdates>,
    panicked: bool,
) {
    if let Some(mut last) = updates.take().and_then(|updates| updates.try_recv()) {
        // The worker is gone; its title answers no longer matter.
        last.title_updates.clear();
        *state = last;
    }
    if panicked {
        *state = StudioUiState::new(StudioConnectionStatus::Failed);
        state.error = Some("Studio worker panicked".to_owned());
    } else if state.connection_status != StudioConnectionStatus::Failed {
        *state = StudioUiState::new(StudioConnectionStatus::Failed);
        state.error = Some("Studio worker stopped unexpectedly".to_owned());
    }
}

/// Most command refusals one unread state carries to the UI.
pub(crate) const MAX_QUEUED_REFUSALS: usize = 32;

pub(crate) struct StatePublisher {
    latest: Arc<Mutex<Option<StudioUiState>>>,
    sender: SyncSender<()>,
    repaint_context: Repaint,
}

pub(crate) struct StateUpdates {
    pub(crate) latest: Arc<Mutex<Option<StudioUiState>>>,
    pub(crate) receiver: Receiver<()>,
}

pub(crate) fn state_mailbox(repaint_context: Repaint) -> (StatePublisher, StateUpdates) {
    let latest = Arc::new(Mutex::new(None));
    let (sender, receiver) = sync_channel(STATE_NOTIFICATION_CAPACITY);
    (
        StatePublisher {
            latest: Arc::clone(&latest),
            sender,
            repaint_context,
        },
        StateUpdates { latest, receiver },
    )
}

impl StatePublisher {
    /// Replaces the latest state. One-shot facts are delivered exactly once:
    /// a state the UI has not taken yet hands its title updates, its input
    /// and grade refusals, its command refusals (queued in arrival order, so
    /// a second refusal cannot replace the first), and (on the same
    /// connection state) its error on to this one, so a meter or monitor
    /// publication landing before the UI's next frame cannot swallow a
    /// command's refusal.
    pub(crate) fn publish(&self, mut state: StudioUiState) -> bool {
        let mut latest = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(previous) = latest.take() {
            if !previous.title_updates.is_empty() {
                let mut updates = previous.title_updates;
                updates.append(&mut state.title_updates);
                state.title_updates = updates;
            }
            if state.catalogue_refusal.is_none() {
                state.catalogue_refusal = previous.catalogue_refusal;
            }
            if !previous.command_refusals.is_empty() {
                let mut refusals = previous.command_refusals;
                refusals.append(&mut state.command_refusals);
                // Bounded: a flood of refusals keeps its newest.
                let excess = refusals.len().saturating_sub(MAX_QUEUED_REFUSALS);
                refusals.drain(..excess);
                state.command_refusals = refusals;
            }
            if state.grade_refusal.is_none() {
                state.grade_refusal = previous.grade_refusal;
            }
            if state.error.is_none() && state.connection_status == previous.connection_status {
                state.error = previous.error;
            }
        }
        *latest = Some(state);
        drop(latest);
        match self.sender.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => {
                self.repaint_context.request_repaint();
                true
            }
            Err(TrySendError::Disconnected(())) => false,
        }
    }
}

impl StateUpdates {
    pub(crate) fn try_recv(&self) -> Option<StudioUiState> {
        self.receiver.try_recv().ok()?;
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

#[derive(Debug)]
pub(crate) struct IdempotencyKeys {
    nonce: String,
    next: u64,
}

impl IdempotencyKeys {
    fn new(nonce: impl Into<String>) -> Self {
        Self {
            nonce: nonce.into(),
            next: 0,
        }
    }

    fn next(&mut self) -> Option<String> {
        self.next = self.next.checked_add(1)?;
        Some(format!("{}:{}", self.nonce, self.next))
    }
}

pub(crate) fn worker_nonce() -> String {
    let started_at_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let sequence = NEXT_WORKER_NONCE.fetch_add(1, Ordering::Relaxed);
    format!(
        "freemix-studio-{}-{started_at_nanos}-{sequence}",
        std::process::id()
    )
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ReconnectWait {
    started: Instant,
    delay: Duration,
}

impl ReconnectWait {
    fn from_runtime(runtime: &StudioRuntime) -> Option<Self> {
        runtime.session().reconnect_backoff().map(|backoff| Self {
            started: Instant::now(),
            delay: Duration::from_millis(backoff.delay_ms),
        })
    }

    fn remaining(self) -> Duration {
        self.delay.saturating_sub(self.started.elapsed())
    }
}

#[derive(Debug)]
pub(crate) enum WorkerFailure {
    Transport(String),
    Resync(String),
    Fatal(String),
    Shutdown,
}

impl WorkerFailure {
    fn message(&self) -> &str {
        match self {
            Self::Transport(message) | Self::Resync(message) | Self::Fatal(message) => message,
            Self::Shutdown => "Studio worker shut down",
        }
    }

    const fn is_recoverable(&self) -> bool {
        matches!(self, Self::Transport(_) | Self::Resync(_))
    }

    const fn invalidates_realization(&self) -> bool {
        self.is_recoverable()
    }
}

#[derive(Debug)]
pub(crate) struct WorkerRecovery {
    pending_command: Option<String>,
    pub(crate) deferred_intents: VecDeque<StudioIntent>,
    reconnect_wait: Option<ReconnectWait>,
    visible_error: Option<String>,
    realization_uncertain: bool,
    deferred_rejections: usize,
    // Never evicted during a worker lifetime; restart is the explicit clear operation.
    pub(crate) terminal_uncertainties: Vec<TerminalUncertaintyNotice>,
}

impl WorkerRecovery {
    pub(crate) fn new(
        visible_error: Option<String>,
        reconnect_wait: Option<ReconnectWait>,
    ) -> Self {
        Self {
            pending_command: None,
            deferred_intents: VecDeque::new(),
            reconnect_wait,
            visible_error,
            realization_uncertain: false,
            deferred_rejections: 0,
            terminal_uncertainties: Vec::new(),
        }
    }

    fn active(&self) -> bool {
        self.reconnect_wait.is_some() || self.pending_command.is_some()
    }

    fn defer_intent(
        &mut self,
        runtime: &mut StudioRuntime,
        intent: StudioIntent,
        publisher: &StatePublisher,
    ) -> bool {
        if let Some(tail) = self.deferred_intents.back_mut()
            && coalesce_adjacent_intent(tail, intent.clone())
        {
            return publish_deferred_runtime(
                runtime,
                publisher,
                &self.deferred_intents,
                self.error(),
                &self.terminal_uncertainties,
            );
        }
        if self.deferred_intents.len() >= DEFERRED_INTENT_CAPACITY
            && !exceeds_capacity_allowed(&intent)
        {
            self.deferred_rejections = self.deferred_rejections.saturating_add(1);
            return publish_runtime_with_uncertainties(
                runtime,
                publisher,
                self.error(),
                &self.terminal_uncertainties,
            );
        }
        self.deferred_intents.push_back(intent);
        publish_deferred_runtime(
            runtime,
            publisher,
            &self.deferred_intents,
            self.error(),
            &self.terminal_uncertainties,
        )
    }

    fn error(&self) -> Option<String> {
        combined_error(
            join_errors(self.visible_error.clone(), self.terminal_error()),
            self.deferred_rejections,
        )
    }

    fn terminal_error(&self) -> Option<String> {
        (!self.terminal_uncertainties.is_empty()).then(|| {
            let commands = self
                .terminal_uncertainties
                .iter()
                .map(|notice| {
                    format!(
                        "{:?} (server receipt {:?})",
                        notice.command_id, notice.received_command_id
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("Terminal command uncertainty remains after authoritative resync: {commands}")
        })
    }

    fn capture_pending_terminal_uncertainty(&mut self, runtime: &StudioRuntime) -> bool {
        let Some(command_id) = self.pending_command.as_ref() else {
            return false;
        };
        let Some(CommandStatus::TerminalUncertain(
            CommandUncertainty::IdempotencyReplayCollision {
                received_command_id,
            },
        )) = runtime
            .session()
            .client()
            .command(command_id)
            .map(|record| &record.status)
        else {
            return false;
        };
        if self
            .terminal_uncertainties
            .iter()
            .any(|notice| notice.command_id == *command_id)
        {
            return true;
        }
        if self.terminal_uncertainties.len() == TERMINAL_UNCERTAINTY_CAPACITY {
            self.visible_error = Some(format!(
                "Terminal uncertainty ledger reached capacity {TERMINAL_UNCERTAINTY_CAPACITY}; restart Studio to explicitly clear operator history"
            ));
            return false;
        }
        self.terminal_uncertainties.push(TerminalUncertaintyNotice {
            command_id: command_id.clone(),
            received_command_id: received_command_id.clone(),
        });
        true
    }
}

pub(crate) fn join_errors(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first}; {second}")),
        (Some(first), None) => Some(first),
        (None, second) => second,
    }
}

pub(crate) fn combined_error(
    transient: Option<String>,
    deferred_rejections: usize,
) -> Option<String> {
    let overflow = (deferred_rejections > 0).then(|| {
        format!(
            "Rejected {deferred_rejections} command(s): Studio deferred command queue reached capacity {DEFERRED_INTENT_CAPACITY}"
        )
    });
    match (transient, overflow) {
        (Some(transient), Some(overflow)) => Some(format!("{transient}; {overflow}")),
        (Some(transient), None) => Some(transient),
        (None, overflow) => overflow,
    }
}

pub(crate) fn cancellation_requested(
    requests: &Receiver<WorkerRequest>,
    deferred_intents: &mut VecDeque<StudioIntent>,
    deferred_rejections: &mut usize,
) -> bool {
    match requests.try_recv() {
        Ok(WorkerRequest::Shutdown) | Err(TryRecvError::Disconnected) => true,
        Ok(WorkerRequest::Intent(intent)) => {
            if let Some(tail) = deferred_intents.back_mut()
                && coalesce_adjacent_intent(tail, intent.clone())
            {
                return false;
            }
            if deferred_intents.len() >= DEFERRED_INTENT_CAPACITY
                && !exceeds_capacity_allowed(&intent)
            {
                *deferred_rejections = deferred_rejections.saturating_add(1);
            } else {
                deferred_intents.push_back(intent);
            }
            false
        }
        Err(TryRecvError::Empty) => false,
    }
}

pub(crate) fn connect_worker(
    runtime: &mut StudioRuntime,
    requests: &Receiver<WorkerRequest>,
    deferred_intents: &mut VecDeque<StudioIntent>,
    deferred_rejections: &mut usize,
) -> Option<Result<SessionEvent, crate::StudioError>> {
    let started = Instant::now();
    let mut shutdown = false;
    let result = runtime.connect_cancellable(CONNECT_TIMEOUT, IO_POLL_INTERVAL, || {
        shutdown = cancellation_requested(requests, deferred_intents, deferred_rejections);
        shutdown || started.elapsed() >= PEER_WAIT_TIMEOUT
    });
    (!shutdown).then_some(result)
}

pub(crate) fn reconnect_worker(
    runtime: &mut StudioRuntime,
    elapsed_backoff: Duration,
    requests: &Receiver<WorkerRequest>,
    deferred_intents: &mut VecDeque<StudioIntent>,
    deferred_rejections: &mut usize,
) -> Option<Result<SessionEvent, crate::StudioError>> {
    let started = Instant::now();
    let mut shutdown = false;
    let result =
        runtime.reconnect_cancellable(elapsed_backoff, CONNECT_TIMEOUT, IO_POLL_INTERVAL, || {
            shutdown = cancellation_requested(requests, deferred_intents, deferred_rejections);
            shutdown || started.elapsed() >= PEER_WAIT_TIMEOUT
        });
    (!shutdown).then_some(result)
}

pub(crate) fn start_worker_runtime(
    config: StudioConfig,
    requests: &Receiver<WorkerRequest>,
    deferred_intents: &mut VecDeque<StudioIntent>,
    deferred_rejections: &mut usize,
) -> Option<Result<StudioRuntime, crate::StudioError>> {
    let started = Instant::now();
    let mut shutdown = false;
    let result = StudioRuntime::new_cancellable(config, IO_POLL_INTERVAL, || {
        shutdown = cancellation_requested(requests, deferred_intents, deferred_rejections);
        shutdown || started.elapsed() >= PEER_WAIT_TIMEOUT
    });
    (!shutdown).then_some(result)
}

pub(crate) fn startup_failure_message(
    error: &crate::StudioError,
    deferred_rejections: usize,
) -> String {
    combined_error(
        Some(format!("Studio startup failed: {error}")),
        deferred_rejections,
    )
    .expect("startup failure always has an error")
}

pub(crate) fn initialize_worker(
    config: StudioConfig,
    requests: &Receiver<WorkerRequest>,
    publisher: &StatePublisher,
) -> Option<(StudioRuntime, WorkerRecovery)> {
    if !publisher.publish(StudioUiState::new(StudioConnectionStatus::Launching)) {
        return None;
    }
    let mut deferred_intents = VecDeque::new();
    let mut deferred_rejections = 0;
    let startup_result = start_worker_runtime(
        config,
        requests,
        &mut deferred_intents,
        &mut deferred_rejections,
    )?;
    let mut runtime = match startup_result {
        Ok(runtime) => runtime,
        Err(error) => {
            let mut state = StudioUiState::new(StudioConnectionStatus::Failed);
            state.error = Some(startup_failure_message(&error, deferred_rejections));
            publisher.publish(state);
            return None;
        }
    };
    if !publish_runtime(
        &mut runtime,
        publisher,
        combined_error(None, deferred_rejections),
    ) {
        return None;
    }
    let connect_result = connect_worker(
        &mut runtime,
        requests,
        &mut deferred_intents,
        &mut deferred_rejections,
    )?;
    let (visible_error, reconnect_wait) = match connect_result {
        Ok(_) => (None, None),
        Err(error) => {
            let reconnect_wait = is_recoverable_failure(&error)
                .then(|| ReconnectWait::from_runtime(&runtime))
                .flatten();
            (
                Some(failure_text("Connection failed", &error)),
                reconnect_wait,
            )
        }
    };
    let mut recovery = WorkerRecovery::new(visible_error, reconnect_wait);
    recovery.deferred_intents = deferred_intents;
    recovery.deferred_rejections = deferred_rejections;
    if !publish_recovery_runtime(&mut runtime, publisher, &recovery) {
        return None;
    }
    Some((runtime, recovery))
}

#[allow(clippy::too_many_lines)]
pub(crate) fn run_worker(
    config: StudioConfig,
    requests: &Receiver<WorkerRequest>,
    publisher: &StatePublisher,
) {
    let Some((mut runtime, mut recovery)) = initialize_worker(config, requests, publisher) else {
        return;
    };
    let started = Instant::now();
    let mut next_heartbeat = Instant::now() + HEARTBEAT_INTERVAL;
    let mut next_record_track_poll = Instant::now() + RECORD_TRACK_POLL_INTERVAL;
    let mut keys = IdempotencyKeys::new(worker_nonce());

    // Poll requests before one bounded socket read so neither source starves.
    loop {
        // Track maps and limits are plain bundle files an operator, another
        // Studio, or the CLI may edit while this console runs; re-read and
        // republish them when their modification stamps change.
        if Instant::now() >= next_record_track_poll {
            next_record_track_poll = Instant::now() + RECORD_TRACK_POLL_INTERVAL;
            if runtime.refresh_record_track_views_if_changed()
                && !publish_recovery_runtime(&mut runtime, publisher, &recovery)
            {
                break;
            }
        }
        if !recovery.active()
            && let Some(intent) = recovery.deferred_intents.pop_front()
        {
            if !handle_worker_intent(
                &mut runtime,
                intent,
                &mut keys,
                requests,
                publisher,
                &mut recovery,
            ) {
                break;
            }
            continue;
        }
        match requests.try_recv() {
            Ok(WorkerRequest::Shutdown) | Err(TryRecvError::Disconnected) => break,
            Ok(WorkerRequest::Intent(
                request @ (StudioIntent::TitlePreview(_)
                | StudioIntent::ScenePreview(_)
                | StudioIntent::ReplayPreview(_)
                | StudioIntent::MultiviewFrame(_)
                | StudioIntent::MultiviewPreview { .. }
                | StudioIntent::AudioPluginStatus(_)
                | StudioIntent::RequestDisplayInventory
                | StudioIntent::RequestCaptureDevices
                | StudioIntent::RequestSystemAudioDevices
                | StudioIntent::RequestAudioOutputDevices
                | StudioIntent::RequestClocks
                | StudioIntent::RequestProjectRecovery { .. }
                | StudioIntent::ProjectBundle { .. }
                | StudioIntent::ProjectSwitch { .. }
                | StudioIntent::CaptureFrozenStill { .. }
                | StudioIntent::RequestAliasEffects { .. }
                | StudioIntent::RequestTitlePreviewState { .. }
                | StudioIntent::TitleRowCursor { .. }
                | StudioIntent::RequestScoreboardState { .. }
                | StudioIntent::RequestCrawlState { .. }
                | StudioIntent::RequestMultiviewState
                | StudioIntent::SetMultiview { .. }
                | StudioIntent::ClearMultiview { .. }
                | StudioIntent::RefreshRecorderTracks
                | StudioIntent::SaveRecorderTrackMap { .. }
                | StudioIntent::SaveRecorderTrackLimits { .. }
                | StudioIntent::SaveRecorderTrackLoudness { .. }
                | StudioIntent::ClockControl { .. }
                | StudioIntent::WebAccess(_)
                | StudioIntent::HealthAlert { .. }
                | StudioIntent::RequestSlideshowSlides { .. }
                | StudioIntent::PagedPage(_)
                | StudioIntent::RequestScreenCaptureTargets
                | StudioIntent::PickScreenCapture { .. }
                | StudioIntent::InputThumbnails { .. }),
            )) => {
                if !handle_preview_request(&mut runtime, request, publisher, &recovery) {
                    break;
                }
                continue;
            }
            Ok(WorkerRequest::Intent(intent)) => {
                if !recovery.defer_intent(&mut runtime, intent, publisher) {
                    break;
                }
                continue;
            }
            Err(TryRecvError::Empty) => {}
        }
        if !recovery.active()
            && recovery.reconnect_wait.is_none()
            && Instant::now() < next_heartbeat
            && runtime.session().is_connected()
        {
            let publish = match runtime.receive_timeout(IO_POLL_INTERVAL) {
                Ok(Some(
                    SessionEvent::Event { .. }
                    | SessionEvent::RuntimeEvent { .. }
                    | SessionEvent::AudioMeters { .. }
                    | SessionEvent::InputThumbnail { .. }
                    | SessionEvent::StreamStatus { .. }
                    | SessionEvent::RecorderStatus { .. }
                    | SessionEvent::ReplayStatus { .. }
                    | SessionEvent::ReelStatus { .. }
                    | SessionEvent::TitlePhases { .. }
                    | SessionEvent::SourceSyncStatus { .. }
                    | SessionEvent::HealthStatus { .. }
                    | SessionEvent::ScopeReport { .. }
                    | SessionEvent::ProjectRecoveryStatus { .. }
                    | SessionEvent::DisplayInventory { .. }
                    | SessionEvent::CaptureDevices { .. }
                    | SessionEvent::SystemAudioDevices { .. }
                    | SessionEvent::AudioOutputDevices { .. }
                    | SessionEvent::WebAccess { .. }
                    | SessionEvent::SlideshowSlides { .. }
                    | SessionEvent::PagedPage { .. }
                    | SessionEvent::AudioPluginStatus { .. }
                    | SessionEvent::ScreenCaptureTargets { .. },
                )) => true,
                // Lossy monitor parts publish only once a frame completes.
                Ok(Some(
                    SessionEvent::MonitorFrame { complete, .. }
                    | SessionEvent::TitlePreview { complete, .. }
                    | SessionEvent::ScenePreview { complete, .. }
                    | SessionEvent::ReplayPreview { complete, .. }
                    | SessionEvent::MultiviewFrame { complete, .. },
                )) => complete,
                Ok(Some(SessionEvent::DiagnosticsResponse { response })) => {
                    runtime.apply_clocks_response(&response);
                    true
                }
                Ok(Some(SessionEvent::ClockControlResponse { response })) => {
                    runtime.apply_clock_control_response(&response);
                    true
                }
                Ok(Some(SessionEvent::ProjectRecoveryResponse { response })) => {
                    runtime.apply_project_recovery_response(&response);
                    true
                }
                Ok(Some(SessionEvent::ProjectBundleResponse { response })) => {
                    runtime.apply_project_bundle_response(&response);
                    true
                }
                Ok(Some(SessionEvent::ProjectSwitchAccepted { response, .. })) => {
                    runtime.apply_project_switch_accepted(&response);
                    recovery.realization_uncertain = true;
                    recovery.visible_error = Some(
                        "Project switched; reconnecting after the daemon's clean restart"
                            .to_owned(),
                    );
                    recovery.reconnect_wait = ReconnectWait::from_runtime(&runtime);
                    true
                }
                Ok(Some(SessionEvent::FrozenStillResponse { response })) => {
                    runtime.apply_frozen_still_response(&response);
                    true
                }
                Ok(Some(SessionEvent::AliasEffectsResponse { response })) => {
                    runtime.apply_alias_effects_response(&response);
                    true
                }
                Ok(Some(SessionEvent::TitlePreviewStateResponse { response })) => {
                    runtime.apply_title_preview_state_response(&response);
                    true
                }
                Ok(Some(SessionEvent::TitleRowCursorResponse { response })) => {
                    runtime.apply_title_row_cursor_response(&response);
                    true
                }
                Ok(Some(SessionEvent::ScoreboardStateResponse { response })) => {
                    runtime.apply_scoreboard_state_response(&response);
                    true
                }
                Ok(Some(SessionEvent::CrawlStateResponse { response })) => {
                    runtime.apply_crawl_state_response(&response);
                    true
                }
                Ok(Some(SessionEvent::MultiviewResponse { response })) => {
                    runtime.apply_multiview_response(&response);
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-project-recovery-")) =>
                {
                    runtime.apply_project_recovery_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        error.error.message.clone(),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-project-bundle-")) =>
                {
                    runtime.apply_project_bundle_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        error.error.message.clone(),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-project-switch-")) =>
                {
                    runtime.apply_project_switch_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        project_switch_refusal(&error),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-frozen-still-")) =>
                {
                    runtime.apply_frozen_still_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        error.error.message.clone(),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-alias-effects-")) =>
                {
                    runtime.apply_alias_effects_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        error.error.message.clone(),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-title-preview-state-")) =>
                {
                    runtime.apply_title_preview_state_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        error.error.message.clone(),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-title-row-cursor-")) =>
                {
                    runtime.apply_title_row_cursor_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        error.error.message.clone(),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-scoreboard-")) =>
                {
                    runtime.apply_scoreboard_state_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        error.error.message.clone(),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-crawl-")) =>
                {
                    runtime.apply_crawl_state_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        error.error.message.clone(),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if error
                        .request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("studio-multiview-")) =>
                {
                    runtime.apply_multiview_error(
                        error.request_id.as_deref().unwrap_or_default(),
                        error.error.message.clone(),
                    );
                    true
                }
                Ok(Some(SessionEvent::ServerError(error)))
                    if animation::preview_error_id(&error).is_some() =>
                {
                    runtime.note_preview_failure(
                        animation::preview_error_id(&error).unwrap_or_default(),
                    );
                    true
                }
                Ok(Some(SessionEvent::Disconnected { cause, .. })) => {
                    runtime.clear_project_bundle_request();
                    runtime.clear_project_switch_request();
                    recovery.visible_error = Some(disconnect_cause_text(cause).to_owned());
                    recovery.reconnect_wait = ReconnectWait::from_runtime(&runtime);
                    true
                }
                Ok(Some(SessionEvent::DurableGap { .. })) => {
                    recovery.realization_uncertain =
                        runtime.session().client().model().view().is_some();
                    recovery.reconnect_wait = ReconnectWait::from_runtime(&runtime);
                    true
                }
                Ok(Some(other)) => {
                    recovery.visible_error = Some(format!("Unexpected idle response: {other:?}"));
                    true
                }
                Ok(None) => false,
                Err(error) => {
                    recovery.visible_error = Some(failure_text("Idle receive failed", &error));
                    if is_recoverable_failure(&error) {
                        recovery.reconnect_wait = ReconnectWait::from_runtime(&runtime);
                    }
                    true
                }
            };
            if publish && !publish_recovery_runtime(&mut runtime, publisher, &recovery) {
                break;
            }
            continue;
        }
        let now = Instant::now();
        let timeout = recovery.reconnect_wait.map_or_else(
            || next_heartbeat.saturating_duration_since(now),
            ReconnectWait::remaining,
        );
        match requests.recv_timeout(timeout) {
            Ok(WorkerRequest::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(WorkerRequest::Intent(
                request @ (StudioIntent::TitlePreview(_)
                | StudioIntent::ScenePreview(_)
                | StudioIntent::ReplayPreview(_)
                | StudioIntent::MultiviewFrame(_)
                | StudioIntent::MultiviewPreview { .. }
                | StudioIntent::AudioPluginStatus(_)
                | StudioIntent::RequestDisplayInventory
                | StudioIntent::RequestCaptureDevices
                | StudioIntent::RequestSystemAudioDevices
                | StudioIntent::RequestAudioOutputDevices
                | StudioIntent::RequestClocks
                | StudioIntent::RequestProjectRecovery { .. }
                | StudioIntent::ProjectBundle { .. }
                | StudioIntent::ProjectSwitch { .. }
                | StudioIntent::CaptureFrozenStill { .. }
                | StudioIntent::RequestAliasEffects { .. }
                | StudioIntent::RequestTitlePreviewState { .. }
                | StudioIntent::TitleRowCursor { .. }
                | StudioIntent::RequestScoreboardState { .. }
                | StudioIntent::RequestCrawlState { .. }
                | StudioIntent::RequestMultiviewState
                | StudioIntent::SetMultiview { .. }
                | StudioIntent::ClearMultiview { .. }
                | StudioIntent::RefreshRecorderTracks
                | StudioIntent::SaveRecorderTrackMap { .. }
                | StudioIntent::SaveRecorderTrackLimits { .. }
                | StudioIntent::SaveRecorderTrackLoudness { .. }
                | StudioIntent::ClockControl { .. }
                | StudioIntent::WebAccess(_)
                | StudioIntent::HealthAlert { .. }
                | StudioIntent::RequestSlideshowSlides { .. }
                | StudioIntent::PagedPage(_)
                | StudioIntent::RequestScreenCaptureTargets
                | StudioIntent::PickScreenCapture { .. }
                | StudioIntent::InputThumbnails { .. }),
            )) => {
                if !handle_preview_request(&mut runtime, request, publisher, &recovery) {
                    break;
                }
            }
            Ok(WorkerRequest::Intent(intent)) => {
                if recovery.active() || !recovery.deferred_intents.is_empty() {
                    if !recovery.defer_intent(&mut runtime, intent, publisher) {
                        break;
                    }
                    continue;
                }
                if !handle_worker_intent(
                    &mut runtime,
                    intent,
                    &mut keys,
                    requests,
                    publisher,
                    &mut recovery,
                ) {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if !handle_worker_timeout(
                    &mut runtime,
                    requests,
                    publisher,
                    &mut recovery,
                    &mut next_heartbeat,
                    started,
                ) {
                    break;
                }
            }
        }
    }
}

/// Sends an exact title or scene preview request at once: previews are
/// lossy and latest-wins, so they never queue behind commands. One that
/// cannot be sent now is reported failed so the window asks again later.
/// A display inventory request (Protocol 2.42) goes out the same way; its
/// reply updates the replicated inventory, and one that cannot be sent is
/// dropped (the dialog's Refresh asks again).
#[allow(clippy::too_many_lines)] // one arm per on-demand request
pub(crate) fn handle_preview_request(
    runtime: &mut StudioRuntime,
    request: StudioIntent,
    publisher: &StatePublisher,
    recovery: &WorkerRecovery,
) -> bool {
    if matches!(request, StudioIntent::RequestDisplayInventory) {
        if recovery.active() {
            // Asked again once the session is back.
            runtime.want_display_inventory();
        } else {
            runtime.request_display_inventory();
        }
        return true;
    }
    // The live input thumbnail feed (Protocol 2.59) is switched the same
    // way; while recovering the choice is kept for the next connect.
    if let StudioIntent::InputThumbnails { enabled } = request {
        if recovery.active() {
            runtime.set_input_thumbnails_later(enabled);
        } else {
            runtime.set_input_thumbnails(enabled);
        }
        return true;
    }
    // The capture devices (IN-001, Protocol 2.47) are asked for the same way.
    if matches!(request, StudioIntent::RequestCaptureDevices) {
        if recovery.active() {
            runtime.want_capture_devices();
        } else {
            runtime.request_capture_devices();
        }
        return true;
    }
    // So is web access management (RC-007, Protocol 2.71); while the
    // session recovers only the wish for the status survives.
    if let StudioIntent::WebAccess(action) = request {
        if recovery.active() {
            runtime.want_web_access();
        } else {
            runtime.request_web_access(action);
        }
        return true;
    }
    // An operator's alert acknowledgement or silence (RC-015, Protocol
    // 2.109) goes out only while connected; one lost to a reconnect is not
    // replayed, and the window shows the daemon's state either way.
    if let StudioIntent::HealthAlert { rule, action } = request {
        if !recovery.active() {
            runtime.request_health_alert(rule, action);
        }
        return true;
    }
    // A slideshow's slide list window (IN-009) is asked for when connected;
    // the Media tab asks again for one that never arrives.
    if let StudioIntent::RequestSlideshowSlides { input, offset } = request {
        if !recovery.active()
            && SlideshowWindowIntent::page(input, offset)
                .validate()
                .is_ok()
        {
            runtime.request_slideshow_slides(input, offset);
        }
        return true;
    }
    // A document page's notes or thumbnail (IN-014) is asked for only
    // while connected; one lost to a reconnect is asked for again by the
    // panel.
    if let StudioIntent::PagedPage(request) = request {
        if !recovery.active() {
            runtime.request_paged_page(request);
        }
        return true;
    }
    // A title's data-binding preview state (GX-005, Protocol 2.181) is read
    // only while connected; the answer updates the editor.
    if let StudioIntent::RequestTitlePreviewState { input } = request {
        if !recovery.active() {
            runtime.request_title_preview_state(input);
        }
        return true;
    }
    // A title's row cursor (GX-005, Protocol 2.183) is operated only while
    // connected; the answer updates the editor.
    if let StudioIntent::TitleRowCursor { input, operation } = request {
        if !recovery.active() {
            runtime.request_title_row_cursor(input, operation);
        }
        return true;
    }
    if let StudioIntent::RequestScoreboardState { input } = request {
        if !recovery.active() {
            runtime.request_scoreboard_state(input);
        }
        return true;
    }
    if let StudioIntent::RequestCrawlState { input } = request {
        if !recovery.active() {
            runtime.request_crawl_state(input);
        }
        return true;
    }
    if matches!(request, StudioIntent::RequestMultiviewState) {
        if !recovery.active() {
            runtime.request_multiview(fm_protocol::MultiviewOperation::Status);
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::SetMultiview { slot, definition } = &request {
        if !recovery.active() {
            runtime.request_multiview(fm_protocol::MultiviewOperation::Set {
                slot: *slot,
                definition: definition.clone(),
            });
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::ClearMultiview { slot } = &request {
        if !recovery.active() {
            runtime.request_multiview(fm_protocol::MultiviewOperation::Clear { slot: *slot });
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::MultiviewPreview {
        slot,
        view,
        x,
        y,
        width,
        height,
    } = &request
    {
        if !recovery.active() {
            runtime.request_multiview(fm_protocol::MultiviewOperation::Preview {
                slot: *slot,
                view: *view,
                x: *x,
                y: *y,
                width: *width,
                height: *height,
            });
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::MultiviewFrame(request) = request {
        if recovery.active() {
            return true;
        }
        runtime.send_multiview_frame(request);
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    // An alias's current effects (IN-024, Protocol 2.168) are read only
    // while connected; the answer updates the editor's list.
    if let StudioIntent::RequestAliasEffects { input } = request {
        if !recovery.active() {
            runtime.request_alias_effects(input);
        }
        return true;
    }
    // A frozen input's PNG export (SW-016, Protocol 2.164) goes out only
    // while connected; the daemon writes it into its bundle and answers with
    // the asset URI.
    if let StudioIntent::CaptureFrozenStill { input } = request {
        if !recovery.active() {
            runtime.request_frozen_still(input);
        }
        return true;
    }
    // So are the system audio devices (AU-011, Protocol 2.68).
    if matches!(request, StudioIntent::RequestSystemAudioDevices) {
        if recovery.active() {
            runtime.want_system_audio_devices();
        } else {
            runtime.request_system_audio_devices();
        }
        return true;
    }
    // So are the headphone output devices (AU-001, Protocol 2.102).
    if matches!(request, StudioIntent::RequestAudioOutputDevices) {
        if recovery.active() {
            runtime.want_audio_output_devices();
        } else {
            runtime.request_audio_output_devices();
        }
        return true;
    }
    // Production clock readings and timer controls (SW-013, Protocol
    // 2.149/2.150) are on-demand and never replayed: a reading lost to a
    // reconnect is asked for by the next window refresh, and a control the
    // operator sent is not repeated.
    if matches!(request, StudioIntent::RequestClocks) {
        if !recovery.active() {
            runtime.request_clocks();
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::RequestProjectRecovery { operation } = &request {
        if !recovery.active() {
            runtime.request_project_recovery(*operation);
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::ProjectBundle { operation } = &request {
        if !recovery.active() {
            runtime.request_project_bundle(operation.clone());
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::ProjectSwitch { operation } = &request {
        if !recovery.active() {
            runtime.request_project_switch(operation.clone());
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if matches!(request, StudioIntent::RefreshRecorderTracks) {
        if !recovery.active() {
            runtime.reload_record_track_views();
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::SaveRecorderTrackMap { slot, document } = &request {
        if !recovery.active() {
            runtime.save_recorder_track_map(*slot, document);
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::SaveRecorderTrackLimits {
        max_seconds,
        max_bytes,
    } = &request
    {
        if !recovery.active() {
            runtime.save_recorder_track_limits(*max_seconds, *max_bytes);
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::SaveRecorderTrackLoudness { loudness } = &request {
        if !recovery.active() {
            runtime.save_recorder_track_loudness(*loudness);
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    if let StudioIntent::ClockControl { name, operation } = &request {
        if !recovery.active() {
            runtime.request_clock_control(name, *operation);
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    // One audio target's plugin chain (2.129, AU-006) is read on demand.
    if let StudioIntent::AudioPluginStatus(request) = request {
        if !recovery.active() {
            runtime.request_audio_plugin_status(request);
        }
        return true;
    }
    // A new pick of a screen capture input's target (IN-011, Protocol
    // 2.85) is not repeated after a reconnect: the operator asks again.
    if let StudioIntent::PickScreenCapture { input } = request {
        if !recovery.active() {
            runtime.pick_screen_capture(input);
        }
        return true;
    }
    // And the screens and windows the server can capture (IN-011).
    if matches!(request, StudioIntent::RequestScreenCaptureTargets) {
        if recovery.active() {
            runtime.want_screen_capture_targets();
        } else {
            runtime.request_screen_capture_targets();
        }
        return true;
    }
    let request_id = match &request {
        StudioIntent::TitlePreview(request) => request.request_id.clone(),
        StudioIntent::ScenePreview(request) => request.request_id.clone(),
        StudioIntent::ReplayPreview(request) => request.request_id.clone(),
        _ => return true,
    };
    if recovery.active() {
        runtime.note_preview_failure(&request_id);
    } else {
        match request {
            StudioIntent::TitlePreview(request) => runtime.send_title_preview(request),
            StudioIntent::ScenePreview(request) => runtime.send_scene_preview(request),
            StudioIntent::ReplayPreview(request) => runtime.send_replay_preview(request),
            _ => {}
        }
    }
    if runtime.preview_failure() == Some(request_id.as_str()) {
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    true
}

#[allow(clippy::too_many_lines)] // one branch per request kind, kept together
pub(crate) fn handle_worker_intent(
    runtime: &mut StudioRuntime,
    intent: StudioIntent,
    keys: &mut IdempotencyKeys,
    requests: &Receiver<WorkerRequest>,
    publisher: &StatePublisher,
    recovery: &mut WorkerRecovery,
) -> bool {
    // A preview deferred behind a command goes out as soon as it is next.
    let intent = match intent {
        request @ (StudioIntent::TitlePreview(_)
        | StudioIntent::ScenePreview(_)
        | StudioIntent::ReplayPreview(_)
        | StudioIntent::MultiviewFrame(_)
        | StudioIntent::MultiviewPreview { .. }
        | StudioIntent::AudioPluginStatus(_)
        | StudioIntent::RequestDisplayInventory
        | StudioIntent::RequestCaptureDevices
        | StudioIntent::RequestSystemAudioDevices
        | StudioIntent::RequestAudioOutputDevices
        | StudioIntent::RequestClocks
        | StudioIntent::RequestProjectRecovery { .. }
        | StudioIntent::ProjectBundle { .. }
        | StudioIntent::ProjectSwitch { .. }
        | StudioIntent::RefreshRecorderTracks
        | StudioIntent::SaveRecorderTrackMap { .. }
        | StudioIntent::SaveRecorderTrackLimits { .. }
        | StudioIntent::SaveRecorderTrackLoudness { .. }
        | StudioIntent::ClockControl { .. }
        | StudioIntent::WebAccess(_)
        | StudioIntent::HealthAlert { .. }
        | StudioIntent::RequestSlideshowSlides { .. }
        | StudioIntent::PagedPage(_)
        | StudioIntent::RequestScreenCaptureTargets
        | StudioIntent::PickScreenCapture { .. }
        | StudioIntent::RequestTitlePreviewState { .. }
        | StudioIntent::RequestScoreboardState { .. }
        | StudioIntent::RequestCrawlState { .. }
        | StudioIntent::RequestMultiviewState
        | StudioIntent::SetMultiview { .. }
        | StudioIntent::ClearMultiview { .. }
        | StudioIntent::InputThumbnails { .. }) => {
            return handle_preview_request(runtime, request, publisher, recovery);
        }
        intent => intent,
    };
    if let StudioIntent::SetAliasEffects { input, effects } = &intent {
        runtime.set_alias_effects(*input, effects.clone());
    }
    let title_preview_input = match &intent {
        StudioIntent::StageTitlePreview { input, .. }
        | StudioIntent::CommitTitlePreview { input, .. }
        | StudioIntent::DiscardTitlePreview { input }
        | StudioIntent::InitScoreboard { input, .. }
        | StudioIntent::ScoreboardAction { input, .. }
        | StudioIntent::SetCrawlTexts { input, .. }
        | StudioIntent::SetCrawlDocument { input, .. } => Some(*input),
        _ => None,
    };
    let refresh_scoreboard = matches!(
        &intent,
        StudioIntent::InitScoreboard { .. } | StudioIntent::ScoreboardAction { .. }
    );
    let refresh_crawl = matches!(
        &intent,
        StudioIntent::SetCrawlTexts { .. } | StudioIntent::SetCrawlDocument { .. }
    );
    let title_request = intent.title_request();
    if recovery.terminal_uncertainties.len() == TERMINAL_UNCERTAINTY_CAPACITY {
        recovery.visible_error = Some(format!(
            "Command not sent: terminal uncertainty ledger reached capacity {TERMINAL_UNCERTAINTY_CAPACITY}; restart Studio to explicitly clear operator history"
        ));
        if let Some(request) = title_request {
            runtime.titles_mut().unsent(request);
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }
    let command_id = match begin_intent(
        runtime,
        intent,
        keys,
        publisher,
        recovery.error(),
        &recovery.terminal_uncertainties,
    ) {
        Ok(command_id) => command_id,
        Err(error) => {
            if let Some(request) = title_request {
                runtime.titles_mut().unsent(request);
            }
            recovery.visible_error = Some(error);
            return publish_runtime_with_uncertainties(
                runtime,
                publisher,
                recovery.error(),
                &recovery.terminal_uncertainties,
            );
        }
    };
    recovery.pending_command = Some(command_id.clone());
    let persistent_error = recovery.terminal_error();
    let terminal_uncertainties = recovery.terminal_uncertainties.clone();
    let publication = CommandPublication {
        publisher,
        publish_updates: true,
        persistent_error: persistent_error.as_deref(),
        terminal_uncertainties: &terminal_uncertainties,
    };
    let result = flush_worker(runtime, requests, recovery).and_then(|()| {
        consume_command_sequence(
            runtime,
            &command_id,
            publication,
            requests,
            &mut recovery.deferred_intents,
            &mut recovery.deferred_rejections,
        )
    });
    match result {
        Ok(()) => {
            recovery.pending_command = None;
            recovery.visible_error = None;
        }
        Err(WorkerFailure::Shutdown) => return false,
        Err(error) => {
            recovery.visible_error = Some(error.message().to_owned());
            if recovery.capture_pending_terminal_uncertainty(runtime) {
                recovery.visible_error = None;
            }
            if error.invalidates_realization() {
                recovery.realization_uncertain = true;
            }
            recovery.reconnect_wait = if error.is_recoverable() {
                ReconnectWait::from_runtime(runtime)
            } else {
                recovery.pending_command = None;
                None
            };
        }
    }
    if let Some(input) = title_preview_input
        && recovery.pending_command.is_none()
    {
        if refresh_scoreboard {
            runtime.request_scoreboard_state(input);
        } else if refresh_crawl {
            runtime.request_crawl_state(input);
        } else {
            runtime.request_title_preview_state(input);
        }
    }
    (recovery.error().is_none() && recovery.deferred_intents.is_empty())
        || publish_recovery_runtime(runtime, publisher, recovery)
}

pub(crate) fn flush_worker(
    runtime: &mut StudioRuntime,
    requests: &Receiver<WorkerRequest>,
    recovery: &mut WorkerRecovery,
) -> Result<(), WorkerFailure> {
    let started = Instant::now();
    let mut shutdown = false;
    let result = runtime.flush_cancellable(IO_POLL_INTERVAL, || {
        shutdown = cancellation_requested(
            requests,
            &mut recovery.deferred_intents,
            &mut recovery.deferred_rejections,
        );
        shutdown || started.elapsed() >= PEER_WAIT_TIMEOUT
    });
    if shutdown {
        Err(WorkerFailure::Shutdown)
    } else {
        result
            .map(|_| ())
            .map_err(|error| worker_error("Could not send command", &error))
    }
}

pub(crate) fn handle_worker_timeout(
    runtime: &mut StudioRuntime,
    requests: &Receiver<WorkerRequest>,
    publisher: &StatePublisher,
    recovery: &mut WorkerRecovery,
    next_heartbeat: &mut Instant,
    started: Instant,
) -> bool {
    if let Some(wait) = recovery.reconnect_wait {
        if !wait.remaining().is_zero() {
            return true;
        }
        let Some(reconnect_result) = reconnect_worker(
            runtime,
            wait.started.elapsed(),
            requests,
            &mut recovery.deferred_intents,
            &mut recovery.deferred_rejections,
        ) else {
            return false;
        };
        match reconnect_result {
            Ok(SessionEvent::Connected { mode }) => {
                recovery.reconnect_wait = None;
                recovery.visible_error = None;
                *next_heartbeat = Instant::now() + HEARTBEAT_INTERVAL;
                if mode == SyncMode::Snapshot {
                    recovery.realization_uncertain = false;
                }
                if !recovery.realization_uncertain
                    && !publish_recovery_runtime(runtime, publisher, recovery)
                {
                    return false;
                }

                if !resume_pending_command(runtime, requests, publisher, recovery) {
                    return false;
                }
            }
            Ok(other) => {
                recovery.visible_error = Some(format!("Unexpected reconnect result: {other:?}"));
                recovery.pending_command = None;
                recovery.reconnect_wait = None;
            }
            Err(error) => {
                recovery.visible_error = Some(failure_text("Reconnect failed", &error));
                if is_resync_failure(&error) {
                    recovery.realization_uncertain = true;
                }
                recovery.reconnect_wait = if is_recoverable_failure(&error) {
                    ReconnectWait::from_runtime(runtime)
                } else {
                    recovery.pending_command = None;
                    None
                };
            }
        }
        return publish_recovery_runtime(runtime, publisher, recovery);
    }

    handle_heartbeat_timeout(
        runtime,
        requests,
        publisher,
        recovery,
        next_heartbeat,
        started,
    )
}

pub(crate) fn resume_pending_command(
    runtime: &mut StudioRuntime,
    requests: &Receiver<WorkerRequest>,
    publisher: &StatePublisher,
    recovery: &mut WorkerRecovery,
) -> bool {
    if let Some(command_id) = recovery.pending_command.clone() {
        let terminal = runtime
            .session()
            .client()
            .command(&command_id)
            .is_some_and(|record| record.status.is_terminal());
        if terminal {
            recovery.pending_command = None;
        } else {
            let persistent_error = recovery.terminal_error();
            let terminal_uncertainties = recovery.terminal_uncertainties.clone();
            let publication = CommandPublication {
                publisher,
                publish_updates: !recovery.realization_uncertain,
                persistent_error: persistent_error.as_deref(),
                terminal_uncertainties: &terminal_uncertainties,
            };
            let result = consume_command_sequence(
                runtime,
                &command_id,
                publication,
                requests,
                &mut recovery.deferred_intents,
                &mut recovery.deferred_rejections,
            );
            match result {
                Ok(()) => recovery.pending_command = None,
                Err(WorkerFailure::Shutdown) => return false,
                Err(error) => {
                    recovery.visible_error = Some(error.message().to_owned());
                    if recovery.capture_pending_terminal_uncertainty(runtime) {
                        recovery.visible_error = None;
                    }
                    if error.invalidates_realization() {
                        recovery.realization_uncertain = true;
                    }
                    recovery.reconnect_wait = if error.is_recoverable() {
                        ReconnectWait::from_runtime(runtime)
                    } else {
                        recovery.pending_command = None;
                        None
                    };
                }
            }
        }
    }
    if recovery.reconnect_wait.is_none() && recovery.realization_uncertain {
        match require_snapshot_reconnect(runtime) {
            Ok(wait) => {
                recovery.reconnect_wait = Some(wait);
                recovery.visible_error = Some(
                    "Runtime realization changed during reconnect; requesting snapshot".to_owned(),
                );
            }
            Err(error) => {
                recovery.visible_error = Some(error.message().to_owned());
                recovery.pending_command = None;
            }
        }
    }
    true
}

#[allow(clippy::too_many_lines)] // one timeout: exit, reconnect, or drain each event kind
pub(crate) fn handle_heartbeat_timeout(
    runtime: &mut StudioRuntime,
    requests: &Receiver<WorkerRequest>,
    publisher: &StatePublisher,
    recovery: &mut WorkerRecovery,
    next_heartbeat: &mut Instant,
    started: Instant,
) -> bool {
    let lifecycle = runtime.lifecycle();
    if let Ok(LifecycleState::DaemonExited { code }) = &lifecycle {
        recovery.realization_uncertain = runtime.session().client().model().view().is_some();
        let _ = runtime.session_mut().disconnect();
        recovery.reconnect_wait = ReconnectWait::from_runtime(runtime);
        recovery.visible_error = Some(format!(
            "Supervised daemon exited with code {code:?}; reconnecting after bounded backoff"
        ));
        if !publish_recovery_runtime(runtime, publisher, recovery) {
            return false;
        }
    }
    if matches!(lifecycle, Ok(LifecycleState::Ready)) {
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let wait_started = Instant::now();
        let mut shutdown = false;
        let heartbeat = runtime.send_heartbeat_cancellable(elapsed_ms, IO_POLL_INTERVAL, || {
            shutdown = cancellation_requested(
                requests,
                &mut recovery.deferred_intents,
                &mut recovery.deferred_rejections,
            );
            shutdown || wait_started.elapsed() >= PEER_WAIT_TIMEOUT
        });
        let result = heartbeat
            .map_err(|error| worker_error("Heartbeat failed", &error))
            .and_then(|heartbeat| {
                let event =
                    loop {
                        let event = runtime
                            .receive_cancellable(IO_POLL_INTERVAL, || {
                                shutdown = cancellation_requested(
                                    requests,
                                    &mut recovery.deferred_intents,
                                    &mut recovery.deferred_rejections,
                                );
                                shutdown || wait_started.elapsed() >= PEER_WAIT_TIMEOUT
                            })
                            .map_err(|error| {
                                worker_error("Heartbeat acknowledgement failed", &error)
                            })?;
                        if let SessionEvent::ProjectSwitchAccepted { response, .. } = &event {
                            runtime.apply_project_switch_accepted(response);
                            return Err(WorkerFailure::Transport(
                                "Project switched; reconnecting after the daemon's clean restart"
                                    .to_owned(),
                            ));
                        }
                        let publish =
                            match &event {
                                SessionEvent::AudioMeters { .. }
                                | SessionEvent::InputThumbnail { .. }
                                | SessionEvent::RuntimeEvent { .. }
                                | SessionEvent::Event { .. }
                                | SessionEvent::StreamStatus { .. }
                                | SessionEvent::RecorderStatus { .. }
                                | SessionEvent::ReplayStatus { .. }
                                | SessionEvent::AudioPluginStatus { .. }
                                | SessionEvent::ReelStatus { .. }
                                | SessionEvent::TitlePhases { .. }
                                | SessionEvent::SourceSyncStatus { .. }
                                | SessionEvent::HealthStatus { .. }
                                | SessionEvent::ScopeReport { .. }
                                | SessionEvent::ProjectRecoveryStatus { .. }
                                | SessionEvent::DisplayInventory { .. }
                                | SessionEvent::CaptureDevices { .. }
                                | SessionEvent::SystemAudioDevices { .. }
                                | SessionEvent::AudioOutputDevices { .. }
                                | SessionEvent::WebAccess { .. }
                                | SessionEvent::SlideshowSlides { .. }
                                | SessionEvent::PagedPage { .. }
                                | SessionEvent::ScreenCaptureTargets { .. } => Some(true),
                                SessionEvent::MonitorFrame { complete, .. }
                                | SessionEvent::TitlePreview { complete, .. }
                                | SessionEvent::ScenePreview { complete, .. }
                                | SessionEvent::ReplayPreview { complete, .. }
                                | SessionEvent::MultiviewFrame { complete, .. } => Some(*complete),
                                SessionEvent::ProjectRecoveryResponse { response } => {
                                    runtime.apply_project_recovery_response(response);
                                    Some(true)
                                }
                                SessionEvent::ProjectBundleResponse { response } => {
                                    runtime.apply_project_bundle_response(response);
                                    Some(true)
                                }
                                SessionEvent::FrozenStillResponse { response } => {
                                    runtime.apply_frozen_still_response(response);
                                    Some(true)
                                }
                                SessionEvent::AliasEffectsResponse { response } => {
                                    runtime.apply_alias_effects_response(response);
                                    Some(true)
                                }
                                SessionEvent::TitlePreviewStateResponse { response } => {
                                    runtime.apply_title_preview_state_response(response);
                                    Some(true)
                                }
                                SessionEvent::TitleRowCursorResponse { response } => {
                                    runtime.apply_title_row_cursor_response(response);
                                    Some(true)
                                }
                                SessionEvent::ScoreboardStateResponse { response } => {
                                    runtime.apply_scoreboard_state_response(response);
                                    Some(true)
                                }
                                SessionEvent::CrawlStateResponse { response } => {
                                    runtime.apply_crawl_state_response(response);
                                    Some(true)
                                }
                                SessionEvent::MultiviewResponse { response } => {
                                    runtime.apply_multiview_response(response);
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error.request_id.as_deref().is_some_and(|id| {
                                        id.starts_with("studio-project-recovery-")
                                    }) =>
                                {
                                    runtime.apply_project_recovery_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        error.error.message.clone(),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error.request_id.as_deref().is_some_and(|id| {
                                        id.starts_with("studio-project-bundle-")
                                    }) =>
                                {
                                    runtime.apply_project_bundle_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        error.error.message.clone(),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error.request_id.as_deref().is_some_and(|id| {
                                        id.starts_with("studio-project-switch-")
                                    }) =>
                                {
                                    runtime.apply_project_switch_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        project_switch_refusal(error),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error.request_id.as_deref().is_some_and(|id| {
                                        id.starts_with("studio-frozen-still-")
                                    }) =>
                                {
                                    runtime.apply_frozen_still_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        error.error.message.clone(),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error.request_id.as_deref().is_some_and(|id| {
                                        id.starts_with("studio-alias-effects-")
                                    }) =>
                                {
                                    runtime.apply_alias_effects_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        error.error.message.clone(),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error.request_id.as_deref().is_some_and(|id| {
                                        id.starts_with("studio-title-preview-state-")
                                    }) =>
                                {
                                    runtime.apply_title_preview_state_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        error.error.message.clone(),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error.request_id.as_deref().is_some_and(|id| {
                                        id.starts_with("studio-title-row-cursor-")
                                    }) =>
                                {
                                    runtime.apply_title_row_cursor_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        error.error.message.clone(),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error
                                        .request_id
                                        .as_deref()
                                        .is_some_and(|id| id.starts_with("studio-scoreboard-")) =>
                                {
                                    runtime.apply_scoreboard_state_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        error.error.message.clone(),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error
                                        .request_id
                                        .as_deref()
                                        .is_some_and(|id| id.starts_with("studio-crawl-")) =>
                                {
                                    runtime.apply_crawl_state_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        error.error.message.clone(),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if error
                                        .request_id
                                        .as_deref()
                                        .is_some_and(|id| id.starts_with("studio-multiview-")) =>
                                {
                                    runtime.apply_multiview_error(
                                        error.request_id.as_deref().unwrap_or_default(),
                                        error.error.message.clone(),
                                    );
                                    Some(true)
                                }
                                SessionEvent::ServerError(error)
                                    if animation::preview_error_id(error).is_some() =>
                                {
                                    runtime.note_preview_failure(
                                        animation::preview_error_id(error).unwrap_or_default(),
                                    );
                                    Some(true)
                                }
                                _ => None,
                            };
                        if let Some(publish) = publish {
                            if publish && !publish_recovery_runtime(runtime, publisher, recovery) {
                                return Err(WorkerFailure::Fatal(
                                    "Studio UI disconnected".to_owned(),
                                ));
                            }
                            continue;
                        }
                        break event;
                    };
                match event {
                    SessionEvent::HeartbeatAcknowledged { acknowledgement }
                        if acknowledgement.heartbeat_sequence == heartbeat.sequence =>
                    {
                        Ok(())
                    }
                    other => Err(unexpected_failure("heartbeat acknowledgement", &other)),
                }
            });
        if shutdown {
            return false;
        }
        if let Err(error) = result {
            recovery.visible_error = Some(error.message().to_owned());
            if error.is_recoverable() {
                recovery.realization_uncertain =
                    runtime.session().client().model().view().is_some();
                recovery.reconnect_wait = ReconnectWait::from_runtime(runtime);
            }
            if !publish_runtime_with_uncertainties(
                runtime,
                publisher,
                recovery.error(),
                &recovery.terminal_uncertainties,
            ) {
                return false;
            }
        }
    }
    *next_heartbeat = Instant::now() + HEARTBEAT_INTERVAL;
    true
}

/// Whether `intent`'s command is checked against its own base rather than
/// the project revision, so it is sent with no expected revision. Preset
/// library edits name their preset by id and are checked against the
/// current library, like a base revision; a live scene layer edit names its
/// scene and layer by id and is checked against them (a drag sends several
/// before the first is replicated).
pub(crate) const fn carries_base_revision(intent: &StudioIntent) -> bool {
    matches!(
        intent,
        StudioIntent::Title(_)
            | StudioIntent::TitleAnimation(_)
            | StudioIntent::SceneAnimation(_)
            | StudioIntent::AnimationPreset(_)
            | StudioIntent::SceneLayer(_)
    )
}

pub(crate) fn begin_intent(
    runtime: &mut StudioRuntime,
    intent: StudioIntent,
    keys: &mut IdempotencyKeys,
    publisher: &StatePublisher,
    persistent_error: Option<String>,
    terminal_uncertainties: &[TerminalUncertaintyNotice],
) -> Result<String, String> {
    let view = runtime.session().client().model().view();
    let title = match &intent {
        StudioIntent::Title(command) => Some(command.clone()),
        _ => None,
    };
    let carries_base_revision = carries_base_revision(&intent);
    let payload = intent_payload(intent, view.as_ref())?;
    let expected_revision = view
        .as_ref()
        .map(|view| view.cursor.revision.get())
        .ok_or_else(|| "Cannot send a command before project state is synchronized".to_owned())?;
    let key = keys
        .next()
        .ok_or_else(|| "Studio idempotency key space is exhausted".to_owned())?;
    // A title or title animation command carries its own base revision; an
    // unrelated project change must not refuse it.
    let expected_revision = (!carries_base_revision).then_some(expected_revision);
    let command = runtime
        .queue_command(payload, key, expected_revision, None)
        .map_err(|error| format!("Could not queue command: {error}"))?;
    if let Some(title) = &title {
        runtime.titles_mut().track(&command.id, title);
    }

    // This publication exposes SelectPreview's optimistic desired state before I/O.
    if !publish_runtime_with_uncertainties(
        runtime,
        publisher,
        persistent_error,
        terminal_uncertainties,
    ) {
        return Err("Studio UI disconnected".to_owned());
    }
    Ok(command.id)
}

pub(crate) fn resolve_input_audio_strip(
    view: Option<&ClientView>,
    input: fm_types::InputId,
    update: InputAudioStripUpdate,
) -> Result<CommandPayload, String> {
    MixerIntent::SetInputAudioStrip { input, update }
        .command_payload(view)
        .map_err(mixer_payload_error)
}

fn mixer_payload_error(refusal: fm_ui_model::Refusal) -> String {
    match refusal {
        fm_ui_model::Refusal::NotSynchronized => {
            "Cannot edit audio before project state is synchronized".to_owned()
        }
        fm_ui_model::Refusal::UnknownInput(_) => {
            "Cannot edit audio: input is no longer available".to_owned()
        }
        other => other.english().to_owned(),
    }
}

const ADD_INPUT_DUPLICATE_SUFFIX: &str = "already exists; open Add input again for a fresh id";
const LIFECYCLE_DUPLICATE_SUFFIX: &str = "already exists; try again for a fresh id";

fn input_refusal_error(refusal: InputRefusal, duplicate_suffix: &str) -> String {
    match refusal {
        InputRefusal::Session(Refusal::NotSynchronized) => {
            "Project state is not synchronized".to_owned()
        }
        InputRefusal::UnknownInput(_) => "Input no longer exists".to_owned(),
        InputRefusal::DuplicateInput(input) => {
            format!("Input {input} {duplicate_suffix}")
        }
        other => other.english().to_owned(),
    }
}

fn input_move_error(refusal: InputRefusal) -> String {
    match refusal {
        InputRefusal::Session(Refusal::NotSynchronized) => {
            "Cannot reorder inputs before project state is synchronized".to_owned()
        }
        InputRefusal::UnknownInput(_) => {
            "Cannot reorder inputs: input is no longer available".to_owned()
        }
        InputRefusal::InputFirst | InputRefusal::InputLast => {
            "Cannot reorder inputs: input is already at the edge".to_owned()
        }
        other => other.english().to_owned(),
    }
}

fn resolve_input_command(
    intent: InputIntent,
    view: Option<&ClientView>,
    duplicate_suffix: &str,
) -> Result<CommandPayload, String> {
    match intent.command_payload(view) {
        Ok(Some(payload)) => Ok(payload),
        Ok(None) => Err("Input workflow request is not a command".to_owned()),
        Err(refusal) => Err(input_refusal_error(refusal, duplicate_suffix)),
    }
}

fn resolve_input_request(
    intent: InputIntent,
    view: Option<&ClientView>,
    non_command: &str,
) -> Result<CommandPayload, String> {
    match intent.command_payload(view) {
        Ok(None) => Err(non_command.to_owned()),
        Ok(Some(payload)) => Ok(payload),
        Err(refusal) => Err(input_refusal_error(refusal, LIFECYCLE_DUPLICATE_SUFFIX)),
    }
}

pub(crate) fn resolve_input_move(
    view: Option<&ClientView>,
    input: fm_types::InputId,
    direction: InputMoveDirection,
) -> Result<CommandPayload, String> {
    input_workflow::input_move_payload(view, input, direction).map_err(input_move_error)
}

fn stream_action_payload_error(refusal: OutputRefusal) -> String {
    match refusal {
        OutputRefusal::Session(Refusal::NotSynchronized) => {
            "Cannot control a stream before project state is synchronized".to_owned()
        }
        OutputRefusal::UnknownStreamTarget(_) => "Stream target no longer exists".to_owned(),
        other => other.english().to_owned(),
    }
}

/// Resolves a stream action against the latest confirmed roster so a target
/// removed after the click is reported instead of sent.
pub(crate) fn resolve_stream_action(
    view: Option<&ClientView>,
    action: StreamAction,
) -> Result<CommandPayload, String> {
    OutputIntent::Stream(action)
        .command_payload(view)
        .map_err(stream_action_payload_error)
}

fn stream_group_payload_error(refusal: OutputRefusal) -> String {
    match refusal {
        OutputRefusal::Session(Refusal::NotSynchronized) => {
            "Cannot control streams before project state is synchronized".to_owned()
        }
        OutputRefusal::NoStreamTargets => "No stream targets are configured".to_owned(),
        other => other.english().to_owned(),
    }
}

/// Resolves Start all / Stop all against the latest confirmed roster.
pub(crate) fn resolve_stream_group(
    view: Option<&ClientView>,
    action: StreamGroupAction,
) -> Result<CommandPayload, String> {
    OutputIntent::StreamGroup(action)
        .command_payload(view)
        .map_err(stream_group_payload_error)
}

fn set_stream_target_payload_error(refusal: OutputRefusal) -> String {
    match refusal {
        OutputRefusal::Session(Refusal::NotSynchronized) => {
            "Cannot configure a stream target before project state is synchronized".to_owned()
        }
        OutputRefusal::UnknownOutput(_) => "Stream target output no longer exists".to_owned(),
        other => other.english().to_owned(),
    }
}

/// Resolves a destination add or edit against the latest confirmed view: its
/// output must still exist.
pub(crate) fn resolve_set_stream_target(
    view: Option<&ClientView>,
    target: WireStreamTargetId,
    config: Box<fm_protocol::StreamTargetConfig>,
    stream_key: fm_protocol::SecretEdit,
    srt_passphrase: fm_protocol::SecretEdit,
) -> Result<CommandPayload, String> {
    OutputIntent::from(StreamTargetIntent::Set {
        target,
        config,
        stream_key,
        srt_passphrase,
    })
    .command_payload(view)
    .map_err(set_stream_target_payload_error)
}

fn remove_stream_target_payload_error(refusal: OutputRefusal) -> String {
    match refusal {
        OutputRefusal::Session(Refusal::NotSynchronized) => {
            "Cannot remove a stream target before project state is synchronized".to_owned()
        }
        OutputRefusal::UnknownStreamTarget(_) => "Stream target no longer exists".to_owned(),
        other => other.english().to_owned(),
    }
}

/// Resolves a destination removal against the latest confirmed view.
pub(crate) fn resolve_remove_stream_target(
    view: Option<&ClientView>,
    target: WireStreamTargetId,
) -> Result<CommandPayload, String> {
    OutputIntent::from(StreamTargetIntent::Remove { target })
        .command_payload(view)
        .map_err(remove_stream_target_payload_error)
}

/// Studio's descriptor for a Stinger slot that has no configuration yet.
const DEFAULT_STINGER_PRELOAD: bool = true;
const DEFAULT_STINGER_AUDIO_POLICY: StingerAudioPolicy = StingerAudioPolicy::MixWithProgram;
const DEFAULT_STINGER_FALLBACK: StingerMissingMediaFallback = StingerMissingMediaFallback::Cut;

/// Resolves a media assignment from the latest confirmed slot: a configured
/// slot keeps every other setting, an unconfigured slot gets Studio defaults.
pub(crate) fn resolve_stinger_assignment(
    view: Option<&ClientView>,
    slot: fm_protocol::WireStingerSlotId,
    media_input: fm_types::InputId,
    default_cut_point_frames: u32,
) -> Result<CommandPayload, String> {
    let view = view.ok_or_else(|| {
        "Cannot configure a Stinger slot before project state is synchronized".to_owned()
    })?;
    if !view.inputs.contains(&media_input) {
        return Err("Stinger media input no longer exists".to_owned());
    }
    let current = view
        .stingers
        .iter()
        .find(|status| status.slot == slot.number());
    Ok(CommandPayload::ConfigureStinger {
        slot,
        media_input: WireInputId::from_domain(media_input),
        preload: current.map_or(DEFAULT_STINGER_PRELOAD, |status| status.preload),
        cut_point_frames: current
            .map_or(default_cut_point_frames, |status| status.cut_point_frames),
        audio_policy: current.map_or(DEFAULT_STINGER_AUDIO_POLICY, |status| status.audio_policy),
        missing_media_fallback: current.map_or(DEFAULT_STINGER_FALLBACK, |status| {
            status.missing_media_fallback
        }),
    })
}

fn overlay_refusal_error(refusal: OverlayRefusal) -> String {
    match refusal {
        OverlayRefusal::Session(Refusal::NotSynchronized) => {
            "Cannot edit overlay before project state is synchronized".to_owned()
        }
        OverlayRefusal::UnknownChannel(_) => {
            "Cannot edit overlay: channel is no longer available".to_owned()
        }
        OverlayRefusal::UnknownOutput(_) => {
            "Cannot edit overlay: output is no longer available".to_owned()
        }
        OverlayRefusal::UnknownInput(_) => "Input no longer exists".to_owned(),
        other => other.english().to_owned(),
    }
}

fn overlay_intent_from_studio(intent: &StudioIntent) -> Option<OverlayIntent> {
    match intent {
        StudioIntent::TakeOverlay { channel, source } => Some(OverlayIntent::TakeOverlay {
            channel: *channel,
            source: *source,
        }),
        StudioIntent::UpdateOverlay { channel, source } => Some(OverlayIntent::UpdateOverlay {
            channel: *channel,
            source: *source,
        }),
        StudioIntent::OverlayOff { channel } => {
            Some(OverlayIntent::OverlayOff { channel: *channel })
        }
        StudioIntent::CycleOverlayTransition {
            channel,
            duration_frames,
        } => Some(OverlayIntent::CycleOverlayTransition {
            channel: *channel,
            duration_frames: *duration_frames,
        }),
        StudioIntent::SetOverlayTransition {
            channel,
            transition,
            duration_frames,
        } => Some(OverlayIntent::SetOverlayTransition {
            channel: *channel,
            transition: *transition,
            duration_frames: *duration_frames,
        }),
        StudioIntent::CycleOverlayPosition { channel } => {
            Some(OverlayIntent::CycleOverlayPosition { channel: *channel })
        }
        StudioIntent::CycleOverlayBorder { channel } => {
            Some(OverlayIntent::CycleOverlayBorder { channel: *channel })
        }
        StudioIntent::QueueOverlay { channel, source } => Some(OverlayIntent::QueueOverlay {
            channel: *channel,
            source: *source,
        }),
        StudioIntent::TakeNextOverlay { channel } => {
            Some(OverlayIntent::TakeNextOverlay { channel: *channel })
        }
        StudioIntent::ToggleOverlayOutput { channel, output } => {
            Some(OverlayIntent::ToggleOverlayOutput {
                channel: *channel,
                output: *output,
            })
        }
        _ => None,
    }
}

#[allow(dead_code)] // compatibility lookup delegated to the overlay workflow model
pub(crate) fn desired_overlay(
    view: Option<&ClientView>,
    channel: fm_protocol::WireOverlayChannelId,
) -> Result<&fm_ui_model::OverlayStatus, String> {
    overlay_workflow::desired_overlay(view, channel).map_err(overlay_refusal_error)
}

#[allow(dead_code)] // compatibility lookup delegated to the overlay workflow model
pub(crate) fn desired_overlay_output_included(
    view: Option<&ClientView>,
    channel: fm_protocol::WireOverlayChannelId,
    output: OutputId,
) -> Result<bool, String> {
    overlay_workflow::desired_overlay_output_included(view, channel, output)
        .map_err(overlay_refusal_error)
}

fn playback_refusal_error(refusal: PlaybackRefusal) -> String {
    match refusal {
        PlaybackRefusal::Session(Refusal::NotSynchronized) => {
            "Project state is not synchronized".to_owned()
        }
        PlaybackRefusal::Session(Refusal::UnknownInput(_)) => "Input no longer exists".to_owned(),
        PlaybackRefusal::MediaListInputExists(input) => {
            format!("Input {input} {ADD_INPUT_DUPLICATE_SUFFIX}")
        }
        other => other.english().to_owned(),
    }
}

fn model_playlist_intent(intent: PlaylistIntent) -> ModelPlaylistIntent {
    match intent {
        PlaylistIntent::Set { loop_mode, entries } => {
            ModelPlaylistIntent::Set { loop_mode, entries }
        }
        PlaylistIntent::Start { from } => ModelPlaylistIntent::Start { from },
        PlaylistIntent::StartAfter { from, after_frames } => {
            ModelPlaylistIntent::StartAfter { from, after_frames }
        }
        PlaylistIntent::Stop => ModelPlaylistIntent::Stop,
        PlaylistIntent::Pause => ModelPlaylistIntent::Pause,
        PlaylistIntent::Resume => ModelPlaylistIntent::Resume,
        PlaylistIntent::Next => ModelPlaylistIntent::Next,
        PlaylistIntent::Previous => ModelPlaylistIntent::Previous,
        PlaylistIntent::Jump { entry } => ModelPlaylistIntent::Jump { entry },
    }
}

fn playback_intent_from_studio(intent: &StudioIntent) -> Option<PlaybackIntent> {
    match intent {
        StudioIntent::Media { input, operation } => Some(PlaybackIntent::Media(
            MediaIntent::from_operation(*input, *operation),
        )),
        StudioIntent::PageNavigate { input, navigation } => {
            Some(PlaybackIntent::Page(PageIntent::new(*input, *navigation)))
        }
        StudioIntent::RequestSlideshowSlides { input, offset } => Some(
            PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(*input, *offset)),
        ),
        StudioIntent::MediaList { input, operation } => Some(PlaybackIntent::MediaList(
            MediaListIntent::new(*input, operation.clone()),
        )),
        StudioIntent::Playlist(intent) => Some(PlaybackIntent::Playlist(model_playlist_intent(
            intent.clone(),
        ))),
        _ => None,
    }
}

fn title_refusal_error(refusal: TitleRefusal) -> String {
    match refusal {
        TitleRefusal::Session(Refusal::NotSynchronized) => {
            "Project state is not synchronized".to_owned()
        }
        other => other.english().to_owned(),
    }
}

fn title_payload_error(refusal: TitleRefusal, non_command: &str) -> String {
    match refusal {
        TitleRefusal::NotACommand => non_command.to_owned(),
        other => title_refusal_error(other),
    }
}

#[allow(clippy::too_many_lines)] // one arm per title workflow payload
fn title_command_without_view(intent: TitleIntent) -> Result<CommandPayload, TitleRefusal> {
    match intent {
        TitleIntent::SetTitleRow {
            input,
            base_revision,
            require,
            values,
            keep_live,
        } => {
            title_workflow::validate_title_row(&values).map_err(TitleRefusal::InvalidRow)?;
            Ok(CommandPayload::SetTitleRow {
                input: WireInputId::from_domain(input),
                base_revision,
                require,
                values,
                keep_live,
            })
        }
        TitleIntent::StageTitlePreview {
            input,
            values,
            policy,
        } => {
            title_workflow::validate_title_row(&values).map_err(TitleRefusal::InvalidRow)?;
            Ok(CommandPayload::TitlePreview {
                input: WireInputId::from_domain(input),
                operation: fm_protocol::TitlePreviewOperation::Stage { policy, values },
            })
        }
        TitleIntent::CommitTitlePreview {
            input,
            base_revision,
            require,
        } => Ok(CommandPayload::TitlePreview {
            input: WireInputId::from_domain(input),
            operation: fm_protocol::TitlePreviewOperation::Commit {
                base_revision,
                require,
            },
        }),
        TitleIntent::DiscardTitlePreview { input } => Ok(CommandPayload::TitlePreview {
            input: WireInputId::from_domain(input),
            operation: fm_protocol::TitlePreviewOperation::Discard,
        }),
        TitleIntent::InitScoreboard {
            input,
            preset,
            home_name,
            home_abbreviation,
            away_name,
            away_abbreviation,
        } => {
            title_workflow::validate_scoreboard_team_texts(
                &home_name,
                &home_abbreviation,
                &away_name,
                &away_abbreviation,
            )
            .map_err(TitleRefusal::InvalidScoreboardInit)?;
            Ok(CommandPayload::Scoreboard {
                input: WireInputId::from_domain(input),
                operation: fm_protocol::ScoreboardOperation::Init {
                    preset,
                    home_name,
                    home_abbreviation,
                    away_name,
                    away_abbreviation,
                },
            })
        }
        TitleIntent::ScoreboardAction {
            input,
            expected_revision,
            entries,
        } => {
            title_workflow::validate_scoreboard_entries(&entries)
                .map_err(TitleRefusal::InvalidScoreboardEntry)?;
            Ok(CommandPayload::Scoreboard {
                input: WireInputId::from_domain(input),
                operation: fm_protocol::ScoreboardOperation::Action {
                    expected_revision,
                    entries,
                },
            })
        }
        TitleIntent::SetCrawlTexts { input, texts } => {
            title_workflow::validate_crawl_texts(&texts).map_err(TitleRefusal::InvalidCrawl)?;
            Ok(CommandPayload::Crawl {
                input: WireInputId::from_domain(input),
                operation: fm_protocol::CrawlOperation::SetTexts { texts },
            })
        }
        TitleIntent::SetCrawlDocument { input, document } => {
            title_workflow::validate_crawl_document(&document)
                .map_err(TitleRefusal::InvalidCrawl)?;
            Ok(CommandPayload::Crawl {
                input: WireInputId::from_domain(input),
                operation: fm_protocol::CrawlOperation::SetDocument { document },
            })
        }
        TitleIntent::SetTitleFieldExposure {
            input,
            field,
            exposed,
        } => Ok(CommandPayload::SetTitleFieldExposure {
            input: WireInputId::from_domain(input),
            field,
            exposed,
        }),
        TitleIntent::TitleAnimation(payload) => Ok(payload),
        TitleIntent::RequestTitlePreviewState { .. }
        | TitleIntent::TitleRowCursor { .. }
        | TitleIntent::RequestScoreboardState { .. }
        | TitleIntent::RequestCrawlState { .. }
        | TitleIntent::TitlePreview(_) => Err(TitleRefusal::NotACommand),
    }
}

fn resolve_title_payload(
    intent: TitleIntent,
    view: Option<&ClientView>,
    non_command: &str,
) -> Result<CommandPayload, String> {
    if view.is_none() && intent.command_kind().is_some() {
        return title_command_without_view(intent)
            .map_err(|refusal| title_payload_error(refusal, non_command));
    }
    intent
        .command_payload(view)
        .map_err(|refusal| title_payload_error(refusal, non_command))
}

#[allow(clippy::too_many_lines)]
pub(crate) fn consume_command_sequence(
    runtime: &mut StudioRuntime,
    command_id: &str,
    publication: CommandPublication<'_>,
    requests: &Receiver<WorkerRequest>,
    deferred_intents: &mut VecDeque<StudioIntent>,
    deferred_rejections: &mut usize,
) -> Result<(), WorkerFailure> {
    let deadline = Instant::now()
        .checked_add(PEER_WAIT_TIMEOUT)
        .expect("peer wait timeout must fit in Instant");
    let mut consumed = 0;
    let result = loop {
        match receive_command_event(
            runtime,
            publication,
            requests,
            deferred_intents,
            deferred_rejections,
            deadline,
            &mut consumed,
        )? {
            SessionEvent::CommandResult { result, intake } => break (result, intake),
            SessionEvent::Event { .. } | SessionEvent::RuntimeEvent { .. } => {}
            other => return Err(unexpected_failure("command result", &other)),
        }
    };
    let (result, intake) = result;
    if result_id(&result) != command_id {
        return Err(WorkerFailure::Fatal(format!(
            "Unexpected command result ID {:?}; expected {command_id:?}",
            result_id(&result)
        )));
    }
    if let Some(answer) = display_output_answer(runtime.session().client(), command_id, &result) {
        runtime.note_display_output_answer(answer);
    }
    let accepted_revision = match &result {
        CommandResult::Accepted { revision, .. } => *revision,
        CommandResult::Rejected {
            code,
            message,
            fields,
            ..
        } => {
            let refusal = catalogue_refusal(runtime.session().client(), command_id, &result);
            let grade = grade_refusal(runtime.session().client(), command_id);
            let notice = command_refusal(runtime.session().client(), command_id, &result);
            if let Some(refusal) =
                animation::animation_refusal(runtime.session().client(), command_id, &result)
            {
                runtime.note_animation_refusal(refusal);
            }
            publication.rejection(
                runtime,
                fm_ui_egui::command_rejection_message(code, message, fields),
                (refusal, grade, notice),
                *deferred_rejections,
            );
            return Ok(());
        }
    };
    publication.update(runtime, *deferred_rejections)?;
    // Snapshot recovery already carries realized state. Resume recovery keeps
    // realization uncertain and forces a snapshot after this replay.
    if matches!(intake, fm_client::Intake::DuplicateResult)
        && runtime
            .session()
            .client()
            .last_applied_cursor()
            .is_some_and(|cursor| cursor.revision >= accepted_revision)
    {
        return Ok(());
    }

    loop {
        match receive_command_event(
            runtime,
            publication,
            requests,
            deferred_intents,
            deferred_rejections,
            deadline,
            &mut consumed,
        )? {
            SessionEvent::Event { event, .. } if event.cursor.revision == accepted_revision => {
                break;
            }
            SessionEvent::Event { event, .. } if event.cursor.revision < accepted_revision => {}
            SessionEvent::Event { event, .. } => {
                return Err(WorkerFailure::Fatal(format!(
                    "Unexpected durable event revision {}; expected {accepted_revision}",
                    event.cursor.revision
                )));
            }
            SessionEvent::RuntimeEvent { .. } => {}
            other => return Err(unexpected_failure("durable event", &other)),
        }
    }
    publication.update(runtime, *deferred_rejections)?;

    loop {
        match receive_command_event(
            runtime,
            publication,
            requests,
            deferred_intents,
            deferred_rejections,
            deadline,
            &mut consumed,
        )? {
            SessionEvent::RuntimeEvent { event, .. } if event.revision == accepted_revision => {
                break;
            }
            SessionEvent::RuntimeEvent { event, .. } if event.revision < accepted_revision => {}
            SessionEvent::RuntimeEvent { event, .. } => {
                return Err(WorkerFailure::Fatal(format!(
                    "Unexpected runtime event revision {}; expected {accepted_revision}",
                    event.revision
                )));
            }
            SessionEvent::Event { .. } => {}
            other => return Err(unexpected_failure("runtime event", &other)),
        }
    }
    publication.update(runtime, *deferred_rejections)?;
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) struct CommandPublication<'a> {
    publisher: &'a StatePublisher,
    publish_updates: bool,
    persistent_error: Option<&'a str>,
    terminal_uncertainties: &'a [TerminalUncertaintyNotice],
}

impl CommandPublication<'_> {
    fn update(
        self,
        runtime: &mut StudioRuntime,
        deferred_rejections: usize,
    ) -> Result<(), WorkerFailure> {
        if self.publish_updates
            && !publish_runtime_with_uncertainties(
                runtime,
                self.publisher,
                combined_error(
                    self.persistent_error.map(str::to_owned),
                    deferred_rejections,
                ),
                self.terminal_uncertainties,
            )
        {
            Err(WorkerFailure::Fatal("Studio UI disconnected".to_owned()))
        } else {
            Ok(())
        }
    }

    fn rejection(
        self,
        runtime: &mut StudioRuntime,
        error: String,
        (catalogue_refusal, grade_refusal, command_refusal): (
            Option<CatalogueRefusal>,
            Option<GradeRefusal>,
            Option<CommandRefusalNotice>,
        ),
        deferred_rejections: usize,
    ) {
        if self.publish_updates {
            let mut state = runtime_state(
                runtime,
                combined_error(
                    join_errors(Some(error), self.persistent_error.map(str::to_owned)),
                    deferred_rejections,
                ),
            );
            state.terminal_uncertainties = self.terminal_uncertainties.to_vec();
            state.catalogue_refusal = catalogue_refusal;
            state.grade_refusal = grade_refusal;
            state.command_refusals = command_refusal.into_iter().collect();
            self.publisher.publish(state);
        }
    }
}

pub(crate) fn count_record(consumed: &mut usize) -> Result<(), WorkerFailure> {
    *consumed = consumed.saturating_add(1);
    if *consumed > MAX_COMMAND_RECORDS {
        Err(WorkerFailure::Fatal(
            "Command response exceeded the record limit".to_owned(),
        ))
    } else {
        Ok(())
    }
}

#[allow(clippy::too_many_lines)] // one branch per command-wait event kind
pub(crate) fn receive_command_event(
    runtime: &mut StudioRuntime,
    publication: CommandPublication<'_>,
    requests: &Receiver<WorkerRequest>,
    deferred_intents: &mut VecDeque<StudioIntent>,
    deferred_rejections: &mut usize,
    deadline: Instant,
    consumed: &mut usize,
) -> Result<SessionEvent, WorkerFailure> {
    let mut shutdown = false;
    loop {
        let result = runtime.receive_cancellable(IO_POLL_INTERVAL, || {
            shutdown = cancellation_requested(requests, deferred_intents, deferred_rejections);
            shutdown || Instant::now() >= deadline
        });
        if shutdown {
            return Err(WorkerFailure::Shutdown);
        }
        let event = result.map_err(|error| worker_error("Command response failed", &error))?;
        if let SessionEvent::ProjectSwitchAccepted { response, .. } = &event {
            runtime.apply_project_switch_accepted(response);
            return Err(WorkerFailure::Transport(
                "Project switched; reconnecting after the daemon's clean restart".to_owned(),
            ));
        }
        if let SessionEvent::ProjectRecoveryResponse { response } = &event {
            runtime.apply_project_recovery_response(response);
            publication.update(runtime, *deferred_rejections)?;
            continue;
        }
        if let SessionEvent::ProjectBundleResponse { response } = &event {
            runtime.apply_project_bundle_response(response);
            publication.update(runtime, *deferred_rejections)?;
            continue;
        }
        if let SessionEvent::ServerError(error) = &event
            && error
                .request_id
                .as_deref()
                .is_some_and(|id| id.starts_with("studio-project-recovery-"))
        {
            runtime.apply_project_recovery_error(
                error.request_id.as_deref().unwrap_or_default(),
                error.error.message.clone(),
            );
            publication.update(runtime, *deferred_rejections)?;
            continue;
        }
        if let SessionEvent::ServerError(error) = &event
            && error
                .request_id
                .as_deref()
                .is_some_and(|id| id.starts_with("studio-project-bundle-"))
        {
            runtime.apply_project_bundle_error(
                error.request_id.as_deref().unwrap_or_default(),
                error.error.message.clone(),
            );
            publication.update(runtime, *deferred_rejections)?;
            continue;
        }
        if let SessionEvent::ServerError(error) = &event
            && error
                .request_id
                .as_deref()
                .is_some_and(|id| id.starts_with("studio-project-switch-"))
        {
            runtime.apply_project_switch_error(
                error.request_id.as_deref().unwrap_or_default(),
                project_switch_refusal(error),
            );
            publication.update(runtime, *deferred_rejections)?;
            continue;
        }
        if matches!(
            event,
            SessionEvent::AudioMeters { .. }
                | SessionEvent::InputThumbnail { .. }
                | SessionEvent::StreamStatus { .. }
                | SessionEvent::RecorderStatus { .. }
                | SessionEvent::ReplayStatus { .. }
                | SessionEvent::AudioPluginStatus { .. }
                | SessionEvent::ReelStatus { .. }
                | SessionEvent::TitlePhases { .. }
                | SessionEvent::SourceSyncStatus { .. }
                | SessionEvent::HealthStatus { .. }
                | SessionEvent::ScopeReport { .. }
                | SessionEvent::ProjectRecoveryStatus { .. }
                | SessionEvent::DisplayInventory { .. }
                | SessionEvent::CaptureDevices { .. }
                | SessionEvent::SystemAudioDevices { .. }
                | SessionEvent::AudioOutputDevices { .. }
                | SessionEvent::WebAccess { .. }
                | SessionEvent::SlideshowSlides { .. }
                | SessionEvent::PagedPage { .. }
                | SessionEvent::ScreenCaptureTargets { .. }
        ) {
            publication.update(runtime, *deferred_rejections)?;
            continue;
        }
        // Lossy monitor parts are status, never command records: they are not
        // counted and publish only once a frame completes.
        if let SessionEvent::MonitorFrame { complete, .. }
        | SessionEvent::TitlePreview { complete, .. }
        | SessionEvent::ScenePreview { complete, .. }
        | SessionEvent::ReplayPreview { complete, .. }
        | SessionEvent::MultiviewFrame { complete, .. } = event
        {
            if complete {
                publication.update(runtime, *deferred_rejections)?;
            }
            continue;
        }
        // A title row-cursor answer is status too, not a command record.
        if let SessionEvent::TitleRowCursorResponse { response } = &event {
            runtime.apply_title_row_cursor_response(response);
            publication.update(runtime, *deferred_rejections)?;
            continue;
        }
        if let SessionEvent::ServerError(error) = &event
            && error
                .request_id
                .as_deref()
                .is_some_and(|id| id.starts_with("studio-title-row-cursor-"))
        {
            runtime.apply_title_row_cursor_error(
                error.request_id.as_deref().unwrap_or_default(),
                error.error.message.clone(),
            );
            publication.update(runtime, *deferred_rejections)?;
            continue;
        }
        // A refused exact preview is no command record either.
        if let SessionEvent::ServerError(error) = &event
            && let Some(request_id) = animation::preview_error_id(error)
        {
            let request_id = request_id.to_owned();
            runtime.note_preview_failure(&request_id);
            publication.update(runtime, *deferred_rejections)?;
            continue;
        }
        count_record(consumed)?;
        if matches!(
            event,
            SessionEvent::Event { .. } | SessionEvent::RuntimeEvent { .. }
        ) {
            publication.update(runtime, *deferred_rejections)?;
        }
        return Ok(event);
    }
}

pub(crate) fn require_snapshot_reconnect(
    runtime: &mut StudioRuntime,
) -> Result<ReconnectWait, WorkerFailure> {
    let client = runtime.session().client();
    let server = client
        .session()
        .map(|session| session.server.clone())
        .ok_or_else(|| {
            WorkerFailure::Fatal("Cannot request snapshot without a session".to_owned())
        })?;
    let revision = client
        .last_applied_cursor()
        .map_or(0, |cursor| cursor.revision);
    // Reuse the client's snapshot-only gap transition so unresolved command
    // records survive the extra reconnect needed to refresh runtime state.
    let gap = DurableGap {
        server,
        requested_after_revision: revision.saturating_sub(2),
        available_from_revision: revision,
        current_revision: revision,
    };
    match runtime
        .session_mut()
        .client_mut()
        .intake(WireMessage::DurableGap(gap))
    {
        Err(ClientError::ResyncRequired { .. }) => {}
        Err(error) => {
            return Err(WorkerFailure::Fatal(format!(
                "Could not request authoritative snapshot: {error}"
            )));
        }
        Ok(intake) => {
            return Err(WorkerFailure::Fatal(format!(
                "Snapshot request unexpectedly succeeded: {intake:?}"
            )));
        }
    }
    runtime.session_mut().disconnect().ok_or_else(|| {
        WorkerFailure::Fatal("Cannot reconnect for snapshot without a transport".to_owned())
    })?;
    ReconnectWait::from_runtime(runtime)
        .ok_or_else(|| WorkerFailure::Fatal("Snapshot reconnect did not enter backoff".to_owned()))
}

/// The operator sentence for a lost control connection: catalog English
/// that the console words in its language, instead of the transport's
/// debug text (`TCP session disconnected (Io(ConnectionRefused)); …`). The
/// attempt number and retry delay are already on the reconnect card.
pub(crate) fn disconnect_cause_text(cause: DisconnectCause) -> &'static str {
    use std::io::ErrorKind;
    match cause {
        DisconnectCause::Eof => Msg::ConnErrClosed.en(),
        DisconnectCause::ServerShutdown => Msg::ConnErrShutdown.en(),
        DisconnectCause::Io(ErrorKind::ConnectionRefused) => Msg::ConnErrRefused.en(),
        DisconnectCause::Io(
            ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe
            | ErrorKind::UnexpectedEof
            | ErrorKind::NotConnected,
        ) => Msg::ConnErrInterrupted.en(),
        DisconnectCause::Io(ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
            Msg::ConnErrTimedOut.en()
        }
        DisconnectCause::Io(
            ErrorKind::NotFound
            | ErrorKind::AddrNotAvailable
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::NetworkDown,
        ) => Msg::ConnErrUnreachable.en(),
        DisconnectCause::Io(_) => Msg::ConnErrNetwork.en(),
    }
}

/// [`disconnect_cause_text`] for an error that is a lost connection.
pub(crate) const fn connection_loss_cause(error: &crate::StudioError) -> Option<DisconnectCause> {
    match error {
        crate::StudioError::Session(TcpSessionError::Disconnected { cause, .. }) => Some(*cause),
        _ => None,
    }
}

/// `{context}: {error}`, or just the operator sentence when the error is a
/// lost connection.
pub(crate) fn failure_text(context: &str, error: &crate::StudioError) -> String {
    connection_loss_cause(error).map_or_else(
        || format!("{context}: {error}"),
        |cause| disconnect_cause_text(cause).to_owned(),
    )
}

pub(crate) fn worker_error(context: &str, error: &crate::StudioError) -> WorkerFailure {
    let message = failure_text(context, error);
    if is_resync_failure(error) {
        WorkerFailure::Resync(message)
    } else if is_transport_failure(error) {
        WorkerFailure::Transport(message)
    } else {
        WorkerFailure::Fatal(message)
    }
}

pub(crate) const fn is_transport_failure(error: &crate::StudioError) -> bool {
    matches!(
        error,
        crate::StudioError::Session(
            TcpSessionError::Disconnected { .. }
                | TcpSessionError::Cancelled { .. }
                | TcpSessionError::Client(ClientError::InvalidHeartbeatAcknowledgement(_))
        )
    )
}

pub(crate) const fn is_resync_failure(error: &crate::StudioError) -> bool {
    matches!(
        error,
        crate::StudioError::Client(ClientError::ResyncRequired { .. })
            | crate::StudioError::Session(
                TcpSessionError::ResyncRequired(_)
                    | TcpSessionError::Client(ClientError::ResyncRequired { .. })
            )
    )
}

pub(crate) const fn is_recoverable_failure(error: &crate::StudioError) -> bool {
    is_transport_failure(error) || is_resync_failure(error)
}

pub(crate) fn unexpected_failure(expected: &str, event: &SessionEvent) -> WorkerFailure {
    let message = match event {
        SessionEvent::ServerError(error) => format!(
            "Server error while awaiting {expected}: {}: {}",
            error.error.code, error.error.message
        ),
        SessionEvent::DurableGap { .. } => {
            return WorkerFailure::Resync(format!(
                "Durable event gap while awaiting {expected}; requesting snapshot"
            ));
        }
        SessionEvent::Disconnected { cause, .. } => {
            return WorkerFailure::Transport(disconnect_cause_text(*cause).to_owned());
        }
        _ => format!("Unexpected response while awaiting {expected}: {event:?}"),
    };
    WorkerFailure::Fatal(message)
}

pub(crate) fn result_id(result: &CommandResult) -> &str {
    match result {
        CommandResult::Accepted { id, .. } | CommandResult::Rejected { id, .. } => id,
    }
}

/// The protocol command one console intent sends, resolved against the
/// replicated `view`; the same mapping the native Studio worker uses.
///
/// # Errors
///
/// Returns why the intent cannot be sent, for example an input that no
/// longer exists.
pub fn studio_intent_payload(
    intent: StudioIntent,
    view: Option<&ClientView>,
) -> Result<CommandPayload, String> {
    intent_payload(intent, view)
}

#[allow(clippy::too_many_lines)]
pub(crate) fn intent_payload(
    intent: StudioIntent,
    view: Option<&ClientView>,
) -> Result<CommandPayload, String> {
    let payload = match intent {
        StudioIntent::RenameInput { input, name } => {
            return resolve_input_command(
                InputIntent::Rename { input, name },
                view,
                LIFECYCLE_DUPLICATE_SUFFIX,
            );
        }
        StudioIntent::MoveInput { input, direction } => {
            return resolve_input_move(view, input, direction);
        }
        StudioIntent::SetInputFreeze { input, frozen } => {
            return resolve_input_command(
                InputIntent::Freeze { input, frozen },
                view,
                LIFECYCLE_DUPLICATE_SUFFIX,
            );
        }
        StudioIntent::SetTitleRow {
            input,
            base_revision,
            require,
            values,
            keep_live,
        } => {
            return resolve_title_payload(
                TitleIntent::SetTitleRow {
                    input,
                    base_revision,
                    require,
                    values,
                    keep_live,
                },
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::StageTitlePreview {
            input,
            values,
            policy,
        } => {
            return resolve_title_payload(
                TitleIntent::StageTitlePreview {
                    input,
                    values,
                    policy,
                },
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::CommitTitlePreview {
            input,
            base_revision,
            require,
        } => {
            return resolve_title_payload(
                TitleIntent::CommitTitlePreview {
                    input,
                    base_revision,
                    require,
                },
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::DiscardTitlePreview { input } => {
            return resolve_title_payload(
                TitleIntent::DiscardTitlePreview { input },
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::RequestTitlePreviewState { input } => {
            return resolve_title_payload(
                TitleIntent::RequestTitlePreviewState { input },
                view,
                "A title preview state read is not a command",
            );
        }
        StudioIntent::TitleRowCursor { input, operation } => {
            return resolve_title_payload(
                TitleIntent::TitleRowCursor { input, operation },
                view,
                "A title row cursor request is not a command",
            );
        }
        StudioIntent::InitScoreboard {
            input,
            preset,
            home_name,
            home_abbreviation,
            away_name,
            away_abbreviation,
        } => {
            return resolve_title_payload(
                TitleIntent::InitScoreboard {
                    input,
                    preset,
                    home_name,
                    home_abbreviation,
                    away_name,
                    away_abbreviation,
                },
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::ScoreboardAction {
            input,
            expected_revision,
            entries,
        } => {
            return resolve_title_payload(
                TitleIntent::ScoreboardAction {
                    input,
                    expected_revision,
                    entries,
                },
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::RequestScoreboardState { input } => {
            return resolve_title_payload(
                TitleIntent::RequestScoreboardState { input },
                view,
                "A scoreboard state read is not a command",
            );
        }
        StudioIntent::SetCrawlTexts { input, texts } => {
            return resolve_title_payload(
                TitleIntent::SetCrawlTexts { input, texts },
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::SetCrawlDocument { input, document } => {
            return resolve_title_payload(
                TitleIntent::SetCrawlDocument { input, document },
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::RequestCrawlState { input } => {
            return resolve_title_payload(
                TitleIntent::RequestCrawlState { input },
                view,
                "A crawl state read is not a command",
            );
        }
        StudioIntent::RequestMultiviewState
        | StudioIntent::SetMultiview { .. }
        | StudioIntent::ClearMultiview { .. }
        | StudioIntent::MultiviewFrame(_)
        | StudioIntent::MultiviewPreview { .. } => {
            return Err("A multiview request is not a command".to_owned());
        }
        StudioIntent::SetAliasEffects { input, effects } => {
            return resolve_input_command(
                InputIntent::SetAliasEffects { input, effects },
                view,
                LIFECYCLE_DUPLICATE_SUFFIX,
            );
        }
        StudioIntent::RequestAliasEffects { input } => {
            return resolve_input_request(
                InputIntent::RequestAliasEffects { input },
                view,
                "An alias-effects read is not a command",
            );
        }
        StudioIntent::SetInputVideoDelay { input, frames } => {
            return resolve_input_command(
                InputIntent::VideoDelay { input, frames },
                view,
                LIFECYCLE_DUPLICATE_SUFFIX,
            );
        }
        StudioIntent::SetSafeAreaGuides { guides } => CommandPayload::SetSafeAreaGuides { guides },
        StudioIntent::SetScopeMonitor { settings } => CommandPayload::SetScopeMonitor { settings },
        StudioIntent::SetInputAudioStrip { input, update } => {
            return resolve_input_audio_strip(view, input, update);
        }
        StudioIntent::SetAudioStripLabel { input, label } => {
            return MixerIntent::SetAudioStripLabel { input, label }
                .command_payload(view)
                .map_err(mixer_payload_error);
        }
        StudioIntent::SetAudioStripGroup { input, group } => {
            return MixerIntent::SetAudioStripGroup { input, group }
                .command_payload(view)
                .map_err(mixer_payload_error);
        }
        StudioIntent::RenameAudioGroup { group, name } => {
            return MixerIntent::RenameAudioGroup { group, name }
                .command_payload(view)
                .map_err(mixer_payload_error);
        }
        StudioIntent::SetAudioGroupLevel {
            group,
            gain_millidb,
            muted,
        } => {
            return MixerIntent::SetAudioGroupLevel {
                group,
                gain_millidb,
                muted,
            }
            .command_payload(view)
            .map_err(mixer_payload_error);
        }
        StudioIntent::AudioMixer(operation) => {
            return MixerIntent::AudioMixer(operation)
                .command_payload(view)
                .map_err(mixer_payload_error);
        }
        StudioIntent::SetFadeToBlackOutput { output, affected } => {
            CommandPayload::SetFadeToBlackOutput {
                output: WireOutputId::from_domain(output),
                affected,
            }
        }
        StudioIntent::SetFadeToBlackOutputDuration {
            output,
            duration_frames,
        } => CommandPayload::SetFadeToBlackOutputDuration {
            output: WireOutputId::from_domain(output),
            duration_frames,
        },
        StudioIntent::SetFadeToBlackCurve { curve } => {
            CommandPayload::SetFadeToBlackCurve { curve }
        }
        StudioIntent::Switching(intent) => intent.command_payload(),
        StudioIntent::AlphaFade { duration_frames } => {
            CommandPayload::AlphaFade { duration_frames }
        }
        StudioIntent::Slide { duration_frames } => CommandPayload::Slide { duration_frames },
        StudioIntent::Zoom { duration_frames } => CommandPayload::Zoom { duration_frames },
        StudioIntent::Transition {
            kind,
            duration_frames,
        } => CommandPayload::Transition {
            kind,
            duration_frames,
        },
        StudioIntent::AssignTransitionFavorite { slot, favorite } => {
            CommandPayload::SetTransitionFavorite { slot, favorite }
        }
        StudioIntent::Stinger {
            slot,
            duration_frames,
        } => CommandPayload::Stinger {
            slot,
            duration_frames,
        },
        intent @ (StudioIntent::TakeOverlay { .. }
        | StudioIntent::UpdateOverlay { .. }
        | StudioIntent::OverlayOff { .. }
        | StudioIntent::CycleOverlayTransition { .. }
        | StudioIntent::SetOverlayTransition { .. }
        | StudioIntent::CycleOverlayPosition { .. }
        | StudioIntent::CycleOverlayBorder { .. }
        | StudioIntent::QueueOverlay { .. }
        | StudioIntent::TakeNextOverlay { .. }
        | StudioIntent::ToggleOverlayOutput { .. }) => {
            let overlay_intent = overlay_intent_from_studio(&intent)
                .ok_or_else(|| "An overlay intent could not be resolved".to_owned())?;
            return overlay_intent
                .command_payload(view)
                .map_err(overlay_refusal_error);
        }
        StudioIntent::Wipe { duration_frames } => CommandPayload::Wipe { duration_frames },
        StudioIntent::FadeToBlack(intent) => intent
            .command_payload(view.map(|view| view.switcher.desired_fade_to_black))
            .map_err(|refusal| match refusal {
                fm_ui_model::Refusal::NotSynchronized => {
                    "Project state is not synchronized".to_owned()
                }
                refusal => refusal.english().to_owned(),
            })?,
        StudioIntent::Recording(action) => {
            return OutputIntent::Recording(action)
                .command_payload(view)
                .map_err(|refusal| refusal.english().to_owned());
        }
        StudioIntent::Stream(action) => return resolve_stream_action(view, action),
        StudioIntent::StreamGroup(action) => return resolve_stream_group(view, action),
        StudioIntent::SetStreamTarget {
            target,
            config,
            stream_key,
            srt_passphrase,
        } => {
            return resolve_set_stream_target(view, target, config, stream_key, srt_passphrase);
        }
        StudioIntent::RemoveStreamTarget { target } => {
            return resolve_remove_stream_target(view, target);
        }
        StudioIntent::AssignStingerMedia {
            slot,
            media_input,
            default_cut_point_frames,
        } => return resolve_stinger_assignment(view, slot, media_input, default_cut_point_frames),
        StudioIntent::RemoveStinger { slot } => {
            let view = view.ok_or_else(|| {
                "Cannot clear a Stinger slot before project state is synchronized".to_owned()
            })?;
            if !view
                .stingers
                .iter()
                .any(|status| status.slot == slot.number())
            {
                return Err(format!("Stinger slot {slot} is not configured"));
            }
            CommandPayload::RemoveStinger { slot }
        }
        StudioIntent::ManualTransition(intent) => intent.command_payload(),
        // History commands name the edit the operator saw, so a concurrent
        // editor's later edit is refused rather than silently reverted.
        StudioIntent::Undo { expected_edit } => CommandPayload::Undo {
            expected_edit: Some(expected_edit),
        },
        StudioIntent::Redo { expected_edit } => CommandPayload::Redo {
            expected_edit: Some(expected_edit),
        },
        StudioIntent::SetProjectLock { locked } => CommandPayload::SetEditLock {
            scope: EditLockScope::Project,
            locked,
        },
        StudioIntent::AddInput {
            input,
            name,
            source,
        } => {
            return resolve_input_command(
                InputIntent::Add {
                    input,
                    name,
                    source,
                },
                view,
                ADD_INPUT_DUPLICATE_SUFFIX,
            );
        }
        StudioIntent::Title(command) => title_payload(&command)
            .map_err(|error| format!("Cannot send title command: {error}"))?,
        StudioIntent::SetTitleFieldExposure {
            input,
            field,
            exposed,
        } => {
            return resolve_title_payload(
                TitleIntent::SetTitleFieldExposure {
                    input,
                    field,
                    exposed,
                },
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::Playlist(intent) => return resolve_playlist_payload(intent, view),
        StudioIntent::Cue(intent) => return resolve_cue_payload(intent, view),
        StudioIntent::Script(intent) => return resolve_script_payload(intent, view),
        StudioIntent::Shortcut(intent) => shortcut_payload(intent),
        StudioIntent::Media { input, operation } => {
            return PlaybackIntent::Media(MediaIntent::from_operation(input, operation))
                .command_payload(view)
                .map_err(playback_refusal_error);
        }
        StudioIntent::MediaList { input, operation } => {
            return PlaybackIntent::MediaList(MediaListIntent::new(input, operation))
                .command_payload(view)
                .map_err(playback_refusal_error);
        }
        StudioIntent::PagedPage(_) => {
            return Err("A document page request is not a command".to_owned());
        }
        StudioIntent::Grade(command) => command.payload(),
        StudioIntent::TitleAnimation(payload) => {
            return resolve_title_payload(
                TitleIntent::TitleAnimation(payload),
                view,
                "A title workflow request is not a command",
            );
        }
        StudioIntent::SceneAnimation(payload) | StudioIntent::AnimationPreset(payload) => payload,
        StudioIntent::SceneLayer(edit) => CommandPayload::SceneLayer(edit),
        StudioIntent::TitlePreview(request) => {
            return resolve_title_payload(
                TitleIntent::TitlePreview(request),
                view,
                "An exact preview request is not a command",
            );
        }
        StudioIntent::ScenePreview(_)
        | StudioIntent::ReplayPreview(_)
        | StudioIntent::AudioPluginStatus(_) => {
            return Err("An exact preview request is not a command".to_owned());
        }
        StudioIntent::RequestDisplayInventory => {
            return Err("A display inventory request is not a command".to_owned());
        }
        StudioIntent::RequestCaptureDevices => {
            return resolve_input_request(
                InputIntent::RequestCaptureDevices,
                view,
                "A capture devices request is not a command",
            );
        }
        StudioIntent::RequestSystemAudioDevices => {
            return resolve_input_request(
                InputIntent::RequestSystemAudioDevices,
                view,
                "A system audio devices request is not a command",
            );
        }
        StudioIntent::RequestAudioOutputDevices => {
            return Err("An audio output devices request is not a command".to_owned());
        }
        StudioIntent::RequestClocks => {
            return Err("A clock readings request is not a command".to_owned());
        }
        StudioIntent::RequestProjectRecovery { .. } => {
            return Err("A project recovery request is not a command".to_owned());
        }
        StudioIntent::ProjectBundle { .. } => {
            return Err("A project bundle request is not a command".to_owned());
        }
        StudioIntent::ProjectSwitch { .. } => {
            return Err("A project switch request is not a command".to_owned());
        }
        StudioIntent::CaptureFrozenStill { input } => {
            return resolve_input_request(
                InputIntent::CaptureStill { input },
                view,
                "A frozen-still capture is not a command",
            );
        }
        StudioIntent::RefreshRecorderTracks => {
            return Err("A recorder track map refresh is not a command".to_owned());
        }
        StudioIntent::SaveRecorderTrackMap { .. } => {
            return Err("A recorder track map save is not a command".to_owned());
        }
        StudioIntent::SaveRecorderTrackLimits { .. } => {
            return Err("A recorder track limit save is not a command".to_owned());
        }
        StudioIntent::SaveRecorderTrackLoudness { .. } => {
            return Err("A recorder track loudness save is not a command".to_owned());
        }
        StudioIntent::ClockControl { .. } => {
            return Err("A clock control is not a command".to_owned());
        }
        StudioIntent::WebAccess(_) => {
            return Err("A web access request is not a command".to_owned());
        }
        StudioIntent::HealthAlert { .. } => {
            return Err("A health alert request is not a command".to_owned());
        }
        StudioIntent::RequestScreenCaptureTargets => {
            return resolve_input_request(
                InputIntent::RequestScreenCaptureTargets,
                view,
                "A screen capture targets request is not a command",
            );
        }
        StudioIntent::PickScreenCapture { input } => {
            return resolve_input_request(
                InputIntent::PickScreenCapture { input },
                view,
                "A screen capture pick request is not a command",
            );
        }
        StudioIntent::InputThumbnails { enabled } => {
            return resolve_input_request(
                InputIntent::InputThumbnails { enabled },
                view,
                "An input thumbnail subscription is not a command",
            );
        }
        StudioIntent::RequestSlideshowSlides { input, offset } => {
            let intent =
                PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input, offset));
            return match intent.command_payload(view) {
                Ok(payload) => Ok(payload),
                Err(PlaybackRefusal::NotACommand) => {
                    Err("A slideshow slides request is not a command".to_owned())
                }
                Err(refusal) => Err(playback_refusal_error(refusal)),
            };
        }
        StudioIntent::PageNavigate { input, navigation } => {
            return PlaybackIntent::Page(PageIntent::new(input, navigation))
                .command_payload(view)
                .map_err(playback_refusal_error);
        }
        StudioIntent::SetSecondaryMix { config } => CommandPayload::SetSecondaryMix {
            number: config.number,
            config,
        },
        StudioIntent::ClearSecondaryMix { number } => CommandPayload::ClearSecondaryMix { number },
        StudioIntent::SecondaryMixCut { number } => CommandPayload::SecondaryMixCut { number },
        StudioIntent::SecondaryMixTransition {
            number,
            kind,
            duration_frames,
        } => CommandPayload::SecondaryMixTransition {
            number,
            kind,
            duration_frames,
        },
        StudioIntent::SecondaryMixFadeToBlack {
            number,
            active,
            duration_frames,
        } => CommandPayload::SecondaryMixFadeToBlack {
            number,
            active,
            duration_frames,
        },
        StudioIntent::SecondaryMixTBarStart { number, kind } => {
            CommandPayload::SecondaryMixStartTBar { number, kind }
        }
        StudioIntent::SecondaryMixTBarPosition { number, position } => {
            CommandPayload::SecondaryMixSetTBarPosition { number, position }
        }
        StudioIntent::SecondaryMixTBarCommit { number } => {
            CommandPayload::SecondaryMixCommitTBar { number }
        }
        StudioIntent::SecondaryMixTBarCancel { number } => {
            CommandPayload::SecondaryMixCancelTBar { number }
        }
        StudioIntent::SetDisplayOutput { slot, config } => {
            CommandPayload::SetDisplayOutput { slot, config }
        }
        StudioIntent::ClearDisplayOutput { slot } => CommandPayload::ClearDisplayOutput { slot },
        StudioIntent::SetLiveLan { config, pin } => CommandPayload::SetLiveLan { config, pin },
        StudioIntent::SetAlertRule(setting) => CommandPayload::SetAlertRule(setting),
        StudioIntent::Replay(operation) => CommandPayload::Replay(operation),
        StudioIntent::Reel(operation) => CommandPayload::Reel(operation),
        StudioIntent::RemoveInput { input } => {
            return resolve_input_command(
                InputIntent::Remove { input },
                view,
                LIFECYCLE_DUPLICATE_SUFFIX,
            );
        }
        StudioIntent::InputLifecycle(operation) => {
            return resolve_input_command(
                InputIntent::Lifecycle(operation),
                view,
                LIFECYCLE_DUPLICATE_SUFFIX,
            );
        }
    };
    Ok(payload)
}

/// Refuses an input lifecycle command whose inputs the latest state
/// contradicts before sending it: an edited, duplicated, or removed input
/// that no longer exists, or a new input whose identifier is already used.
#[allow(dead_code)] // compatibility wrapper delegated to the input workflow model
pub(crate) fn check_input_lifecycle(
    view: &ClientView,
    operation: &fm_protocol::InputLifecycleOperation,
) -> Result<(), String> {
    input_workflow::check_input_lifecycle(view, operation)
        .map_err(|refusal| input_refusal_error(refusal, LIFECYCLE_DUPLICATE_SUFFIX))
}

/// Converts one egui cue intent into the toolkit-free workflow intent.
fn model_cue_intent(intent: fm_ui_egui::CueIntent) -> ModelCueIntent {
    match intent {
        fm_ui_egui::CueIntent::Set { list, spec } => ModelCueIntent::Set { list, spec },
        fm_ui_egui::CueIntent::Remove { list } => ModelCueIntent::Remove { list },
        fm_ui_egui::CueIntent::Control { list, operation } => {
            ModelCueIntent::Control { list, operation }
        }
    }
}

/// Converts one egui script intent into the toolkit-free workflow intent.
fn model_script_intent(intent: fm_ui_egui::ScriptIntent) -> ModelScriptIntent {
    match intent {
        fm_ui_egui::ScriptIntent::Set {
            script,
            name,
            source,
        } => ModelScriptIntent::Set {
            script,
            name,
            source,
        },
        fm_ui_egui::ScriptIntent::Remove { script } => ModelScriptIntent::Remove { script },
        fm_ui_egui::ScriptIntent::Run { script } => ModelScriptIntent::Run { script },
        fm_ui_egui::ScriptIntent::Stop { runs } => ModelScriptIntent::Stop { runs },
    }
}

fn cue_refusal_error(refusal: CueRefusal) -> String {
    match refusal {
        CueRefusal::Session(Refusal::NotSynchronized) => {
            "Project state is not synchronized".to_owned()
        }
        CueRefusal::UnknownInput(_) => "Input no longer exists".to_owned(),
        other => other.english().to_owned(),
    }
}

fn script_refusal_error(refusal: ScriptRefusal) -> String {
    match refusal {
        ScriptRefusal::Session(Refusal::NotSynchronized) => {
            "Project state is not synchronized".to_owned()
        }
        other => other.english().to_owned(),
    }
}

fn resolve_cue_payload(
    intent: fm_ui_egui::CueIntent,
    view: Option<&ClientView>,
) -> Result<CommandPayload, String> {
    let context = match view {
        Some(view) => CueContext::from_view(view),
        None => CueContext::empty(),
    };
    model_cue_intent(intent)
        .command_payload(context)
        .map_err(cue_refusal_error)
}

fn resolve_script_payload(
    intent: fm_ui_egui::ScriptIntent,
    view: Option<&ClientView>,
) -> Result<CommandPayload, String> {
    let context = match view {
        Some(view) => ScriptContext::from_view(view),
        None => ScriptContext::empty(),
    };
    model_script_intent(intent)
        .command_payload(context)
        .map_err(script_refusal_error)
}

/// The protocol command for one Cues tab action (RC-017).
#[allow(dead_code)] // compatibility wrapper delegated to the cue workflow model
pub(crate) fn cue_payload(intent: fm_ui_egui::CueIntent) -> CommandPayload {
    resolve_cue_payload(intent, None).expect("a cue intent without a view is a command")
}

/// The protocol command for one Scripts window action (RC-011).
#[allow(dead_code)] // compatibility wrapper delegated to the script workflow model
pub(crate) fn script_payload(intent: fm_ui_egui::ScriptIntent) -> CommandPayload {
    resolve_script_payload(intent, None).expect("a script intent without a view is a command")
}

/// The protocol command for one Shortcuts window action or user shortcut
/// fire (RC-004).
/// The input an OSC message numbers (RC-004): the `number`th input of the
/// bank, 1-based, as `/freemix/switcher/preview/<n>` numbers them.
#[allow(dead_code)] // compatibility wrapper delegated to the device workflow model
pub(crate) fn osc_input(
    state: &StudioUiState,
    number: core::num::NonZeroU32,
) -> Option<fm_types::InputId> {
    device_workflow::osc_input(state.view.as_ref()?.inputs.as_slice(), number)
}

pub(crate) fn shortcut_payload(
    intent: fm_ui_model::shortcut_workflow::ShortcutIntent,
) -> CommandPayload {
    intent.command_payload()
}

fn resolve_playlist_payload(
    intent: PlaylistIntent,
    view: Option<&ClientView>,
) -> Result<CommandPayload, String> {
    PlaybackIntent::Playlist(model_playlist_intent(intent))
        .command_payload(view)
        .map_err(playback_refusal_error)
}

#[allow(dead_code)] // compatibility wrapper delegated to the playback workflow model
pub(crate) fn playlist_payload(intent: PlaylistIntent) -> CommandPayload {
    resolve_playlist_payload(intent, None).expect("a playlist intent without a view is a command")
}

/// The live input add or remove a command payload carries, if any.
pub(crate) fn catalogue_request(payload: &CommandPayload) -> Option<CatalogueRequest> {
    match payload {
        CommandPayload::AddInput { input, name, .. }
        | CommandPayload::MediaList {
            input,
            operation: fm_protocol::MediaListOperation::Create { name, .. },
        } => Some(CatalogueRequest::Add {
            input: input.to_domain(),
            name: name.clone(),
        }),
        CommandPayload::RemoveInput { input } => Some(CatalogueRequest::Remove {
            input: input.to_domain(),
        }),
        _ => None,
    }
}

/// The refusal of a live input add or remove, with its stable reason code,
/// for the console's refusal toast.
pub(crate) fn catalogue_refusal(
    client: &Client,
    command_id: &str,
    result: &CommandResult,
) -> Option<CatalogueRefusal> {
    let CommandResult::Rejected {
        code,
        message,
        fields,
        reason: typed_reason,
        ..
    } = result
    else {
        return None;
    };
    let request = catalogue_request(&client.command(command_id)?.command.payload)?;
    let issue = fields.first();
    Some(CatalogueRefusal {
        command_id: command_id.to_owned(),
        request,
        code: code.clone(),
        reason: issue.map(|issue| issue.code.clone()),
        message: issue.map_or_else(|| message.clone(), |issue| issue.message.clone()),
        typed_reason: typed_reason.clone(),
    })
}

/// The server's answer to a display-output set or clear (OR-011): the
/// revision it lands at, or why it was refused, for the Fullscreen outputs
/// dialog to settle that slot's draft.
pub(crate) fn display_output_answer(
    client: &Client,
    command_id: &str,
    result: &CommandResult,
) -> Option<fm_ui_egui::DisplayOutputAnswer> {
    let slot = match &client.command(command_id)?.command.payload {
        CommandPayload::SetDisplayOutput { slot, .. }
        | CommandPayload::ClearDisplayOutput { slot } => *slot,
        _ => return None,
    };
    let outcome = match result {
        CommandResult::Accepted { revision, .. } => Ok(*revision),
        CommandResult::Rejected {
            code,
            message,
            fields,
            ..
        } => Err(fm_ui_egui::command_rejection_message(code, message, fields)),
    };
    Some(fm_ui_egui::DisplayOutputAnswer {
        command_id: command_id.to_owned(),
        slot,
        outcome,
    })
}

/// The refusal of a grade command, naming the target a refused grade set
/// addressed, so the Colour window marks that draft as not on air.
/// The notice of refused command `command_id`, noting the script a refused
/// `script_run` asked to run (a cue GO's script step refuses with the same
/// typed reason, Protocol 2.60).
pub(crate) fn command_refusal(
    client: &Client,
    command_id: &str,
    result: &CommandResult,
) -> Option<CommandRefusalNotice> {
    let notice = CommandRefusalNotice::from_result(result)?;
    Some(match client.command(command_id) {
        Some(record) => notice.with_command(&record.command.payload),
        None => notice,
    })
}

pub(crate) fn grade_refusal(client: &Client, command_id: &str) -> Option<GradeRefusal> {
    let command = GradeCommand::from_payload(&client.command(command_id)?.command.payload)?;
    Some(GradeRefusal {
        command_id: command_id.to_owned(),
        target: command.target(),
    })
}

/// Unresolved live input adds and removes, in send order. Like the recorder
/// flags, a request clears exactly when its command resolves.
pub(crate) fn catalogue_pending_requests(client: &Client) -> Vec<CatalogueRequest> {
    client
        .model()
        .pending_commands()
        .iter()
        .filter_map(|command| client.command(command.id.as_str()))
        .filter_map(|record| catalogue_request(&record.command.payload))
        .collect()
}

pub(crate) const fn lifecycle_status(lifecycle: LifecycleState) -> StudioConnectionStatus {
    match lifecycle {
        LifecycleState::LaunchingDaemon => StudioConnectionStatus::Launching,
        LifecycleState::Disconnected => StudioConnectionStatus::Disconnected,
        LifecycleState::Connecting => StudioConnectionStatus::Connecting,
        LifecycleState::Synchronizing => StudioConnectionStatus::Synchronizing,
        LifecycleState::Ready => StudioConnectionStatus::Ready,
        LifecycleState::Backoff(_) => StudioConnectionStatus::Backoff,
        LifecycleState::ProtocolMismatch => StudioConnectionStatus::ProtocolMismatch,
        LifecycleState::DaemonExited { .. }
        | LifecycleState::DaemonFailed
        | LifecycleState::RestartLimitReached
        | LifecycleState::ResyncRequired => StudioConnectionStatus::Failed,
    }
}

/// Reconnect attempt facts for the operator while the client is in backoff.
pub(crate) const fn lifecycle_reconnect(lifecycle: LifecycleState) -> Option<ReconnectStatus> {
    match lifecycle {
        LifecycleState::Backoff(backoff) => Some(ReconnectStatus {
            attempt: backoff.attempt,
            delay_ms: backoff.delay_ms,
        }),
        _ => None,
    }
}

#[allow(clippy::too_many_lines)]
pub(crate) fn project_switch_refusal(error: &fm_protocol::ErrorMessage) -> String {
    format!("{}: {}", error.error.code, error.error.message)
}

#[allow(clippy::too_many_lines)] // one state publication mapping over every runtime value
pub(crate) fn runtime_state(runtime: &mut StudioRuntime, error: Option<String>) -> StudioUiState {
    let (connection_status, reconnect, lifecycle_error) = match runtime.lifecycle() {
        Ok(lifecycle) => (
            lifecycle_status(lifecycle),
            lifecycle_reconnect(lifecycle),
            None,
        ),
        Err(error) => (
            StudioConnectionStatus::Failed,
            None,
            Some(format!("Lifecycle check failed: {error}")),
        ),
    };
    let client = runtime.session().client();
    let permissions = client
        .session()
        .map(|session| session.permissions.as_slice());
    let (can_select_preview, can_transition) = switcher_permissions(permissions);
    let can_control_audio =
        permissions.is_some_and(|values| values.iter().any(|value| value == "control_audio"));
    let can_edit_project =
        permissions.is_some_and(|values| values.iter().any(|value| value == "edit_project"));
    let mut state = StudioUiState::new(connection_status)
        .with_switcher_permissions(can_select_preview, can_transition)
        .with_audio_permission(can_control_audio)
        .with_edit_project_permission(can_edit_project);
    state.reconnect = reconnect;
    state.project_recovery = runtime
        .project_recovery()
        .cloned()
        .or_else(|| runtime.session().latest_project_recovery().cloned());
    state.project_recovery_error = runtime.project_recovery_error().map(str::to_owned);
    state.project_recovery_pending = runtime.project_recovery_pending();
    state.project_bundle_outcome = runtime.project_bundle_outcome().cloned();
    state.project_bundle_error = runtime.project_bundle_error().map(str::to_owned);
    state.project_bundle_pending = runtime.project_bundle_pending();
    state.project_switch = runtime.project_switch().cloned();
    state.project_switch_error = runtime.project_switch_error().map(str::to_owned);
    state.project_switch_pending = runtime.project_switch_pending();
    if let Some(status) = runtime.session().latest_project_recovery()
        && let Some(generation) = status.startup_recovered_generation
    {
        let revision = status
            .startup_recovered_revision
            .map_or_else(String::new, |revision| format!(" at revision {revision}"));
        let skipped = if status.startup_rejected_generations == 0 {
            String::new()
        } else {
            format!(
                "; skipped {} unusable newer generation(s)",
                status.startup_rejected_generations
            )
        };
        state.notice = Some(format!(
            "Recovered the show from autosave generation {generation}{revision}{skipped}"
        ));
    }
    let ready = connection_status == StudioConnectionStatus::Ready;
    state.title_access = TitleAccess::from_permissions(ready, permissions.unwrap_or_default());
    if ready {
        state.project_state = client.model().state().cloned();
        let view = client.model().view();
        state.streams = view
            .as_ref()
            .map_or_else(Vec::new, |render| render.streams.clone());
        if let Some(view) = &view {
            state.audio_meters = runtime.session().latest_audio_meters().cloned();
            state.stream_status = runtime.session().latest_stream_status().cloned();
            state.title_phases = runtime.session().latest_title_phases().cloned();
            if let Some(status) = runtime.session().latest_recorder_status() {
                for sample in &status.samples {
                    let slot = usize::from(sample.recorder.get()) - 1;
                    if let Some(realized) = state.recorder_realized.get_mut(slot) {
                        *realized = Some(sample.clone());
                    }
                }
            }
            state
                .recorder_track_maps
                .clone_from(runtime.record_track_maps());
            state
                .recorder_track_documents
                .clone_from(runtime.record_track_documents());
            state
                .recorder_track_status
                .clone_from(runtime.record_track_status());
            state.recorder_track_limits = runtime.record_track_limits();
            state.recorder_track_loudness = runtime.record_track_loudness();
            state.recorder_tracks_local = runtime.record_tracks_local();
            state.recorder_track_error = runtime.record_track_error().map(str::to_owned);
            state.source_sync = runtime.session().latest_source_sync_status().cloned();
            state.scope_report = runtime.session().latest_scope_report().cloned();
            state.replay = runtime
                .session()
                .latest_replay_status()
                .cloned()
                .map(Box::new);
            if let Some(status) = runtime.session().latest_reel_status() {
                state.set_reel_status(status.clone());
            }
            state.health = runtime
                .session()
                .latest_health_status()
                .cloned()
                .map(Box::new);
            state.clocks = runtime.clocks().to_vec();
            state.clocks_error = runtime.clocks_error().map(str::to_owned);
            state.frozen_still = runtime.frozen_still().cloned();
            state.frozen_still_error = runtime.frozen_still_error().map(str::to_owned);
            state.alias_effects = runtime.alias_effects().clone();
            state.alias_effects_error = runtime
                .alias_effects_error()
                .map(|(input, message)| (input, message.to_owned()));
            state.title_preview_states = runtime.title_preview_states().clone();
            state.title_preview_state_error = runtime
                .title_preview_state_error()
                .map(|(input, message)| (input, message.to_owned()));
            state.title_row_cursors = runtime.title_row_cursors().clone();
            state.title_row_cursor_error = runtime
                .title_row_cursor_error()
                .map(|(input, message)| (input, message.to_owned()));
            state.scoreboard_states = runtime.scoreboard_states().clone();
            state.scoreboard_state_error = runtime
                .scoreboard_state_error()
                .map(|(input, message)| (input, message.to_owned()));
            state.crawl_states = runtime.crawl_states().clone();
            state.crawl_state_error = runtime
                .crawl_state_error()
                .map(|(input, message)| (input, message.to_owned()));
            state.multiviews = runtime.multiviews().to_vec();
            state.multiview_error = runtime.multiview_error().map(str::to_owned);
            state.multiview_pending = runtime.multiview_pending();
            state.multiview_frames = std::array::from_fn(|index| {
                let slot = u8::try_from(index + 1).ok()?;
                runtime
                    .session()
                    .latest_multiview_frame(slot)
                    .map(|(image, _)| image.clone())
            });
            state.recording_desired = recording_desired_slots(view);
        }
        state.view = view;
        for tap in MonitorTap::ALL {
            state.monitor_images[tap.index()] = runtime
                .session()
                .latest_monitor_frame(tap)
                .map(|(image, received_at)| (image.clone(), received_at));
        }
        // Live input thumbnails (Protocol 2.59): shared pixels, no copy.
        state
            .input_thumbnails
            .clone_from(runtime.session().latest_input_thumbnails());
        // Document page notes and thumbnails (IN-014).
        state
            .paged_pages
            .clone_from(runtime.session().paged_pages());
        // Media list item pictures (IN-006): shared pixels, no copy.
        state
            .item_thumbnails
            .clone_from(runtime.session().latest_item_thumbnails());
    }
    state
        .recorder_track_maps
        .clone_from(runtime.record_track_maps());
    state.recorder_tracks_local = runtime.record_tracks_local();
    state.recorder_track_error = runtime.record_track_error().map(str::to_owned);
    state.pending_commands = client.model().pending_commands().len();
    state.recording_pending = recording_command_pending(client);
    state.stream_pending = stream_command_pending_targets(client);
    state.stream_group_pending = stream_group_command_pending(client);
    state.catalogue_pending = catalogue_pending_requests(client);
    state.error = error.or(lifecycle_error);
    state.title_updates = runtime.take_title_updates(ready);
    state.title_previews = runtime.transport() == ControlTransport::Tcp;
    if ready {
        // Title and scene previews share the canvas: the newer one shows.
        let session = runtime.session();
        state.title_preview = match (
            session.latest_title_preview(),
            session.latest_scene_preview(),
        ) {
            (Some((title, title_at)), Some((scene, scene_at))) => {
                Some(if scene_at > title_at { scene } else { title }.clone())
            }
            (Some((image, _)), None) | (None, Some((image, _))) => Some(image.clone()),
            (None, None) => None,
        };
    }
    state.title_preview_failed = runtime
        .preview_failure()
        .filter(|request| !request.starts_with("replay-preview"))
        .map(str::to_owned);
    state.replay_preview = runtime
        .session()
        .latest_replay_preview()
        .map(|(image, _)| image.clone());
    state.replay_preview_failed = runtime
        .preview_failure()
        .filter(|request| request.starts_with("replay-preview"))
        .map(str::to_owned);
    state.audio_plugin_status = runtime.session().latest_audio_plugin_status().cloned();
    state.title_animation_refusal = runtime.animation_refusal().cloned();
    state
        .display_output_answers
        .clone_from(runtime.display_output_answers());
    state
}

/// Projects the replicated two-slot recording roster into the fixed per-slot
/// desired flags the UI renders, in slot order.
pub(crate) fn recording_desired_slots(view: &ClientView) -> [bool; 2] {
    fm_ui_model::output_workflow::recording_desired_slots(view)
}

/// Projects the pending output commands from the client's unresolved
/// command payloads, in arrival order.
fn pending_output_state(client: &Client) -> PendingOutputState {
    PendingOutputState::from_payloads(
        client
            .model()
            .pending_commands()
            .iter()
            .filter_map(|command| client.command(command.id.as_str()))
            .map(|record| &record.command.payload),
    )
}

/// Per-slot pending flags for unresolved `record_start`/`record_stop`
/// commands. The replicated model keeps an accepted command pending until its
/// durable revision is applied and removes a rejected one at its result, so a
/// slot's flag clears exactly when that slot's command resolves.
pub(crate) fn recording_command_pending(client: &Client) -> [bool; 2] {
    pending_output_state(client).recording_pending
}

/// Stream targets with an unresolved `stream_start`/`stream_stop` command, in
/// first-pending order without duplicates. Like the recorder flags, a target
/// clears exactly when its command resolves.
pub(crate) fn stream_command_pending_targets(client: &Client) -> Vec<WireStreamTargetId> {
    pending_output_state(client).stream_pending_targets
}

/// Whether a Start all or Stop all command is still unresolved.
pub(crate) fn stream_group_command_pending(client: &Client) -> bool {
    pending_output_state(client).stream_group_pending
}

pub(crate) fn switcher_permissions(permissions: Option<&[String]>) -> (bool, bool) {
    (
        permissions.is_some_and(|values| values.iter().any(|value| value == "select_preview")),
        permissions.is_some_and(|values| values.iter().any(|value| value == "transition")),
    )
}

pub(crate) fn publish_runtime(
    runtime: &mut StudioRuntime,
    publisher: &StatePublisher,
    error: Option<String>,
) -> bool {
    publisher.publish(runtime_state(runtime, error))
}

pub(crate) fn publish_runtime_with_uncertainties(
    runtime: &mut StudioRuntime,
    publisher: &StatePublisher,
    error: Option<String>,
    terminal_uncertainties: &[TerminalUncertaintyNotice],
) -> bool {
    let mut state = runtime_state(runtime, error);
    state.terminal_uncertainties = terminal_uncertainties.to_vec();
    publisher.publish(state)
}

pub(crate) fn publish_deferred_runtime(
    runtime: &mut StudioRuntime,
    publisher: &StatePublisher,
    deferred: &VecDeque<StudioIntent>,
    error: Option<String>,
    terminal_uncertainties: &[TerminalUncertaintyNotice],
) -> bool {
    let mut state = runtime_state(runtime, error);
    state.terminal_uncertainties = terminal_uncertainties.to_vec();
    state.notice = Some(format!(
        "Queued {} command(s) in operator FIFO",
        deferred.len()
    ));
    publisher.publish(state)
}

pub(crate) fn publish_recovery_runtime(
    runtime: &mut StudioRuntime,
    publisher: &StatePublisher,
    recovery: &WorkerRecovery,
) -> bool {
    // Between commands the worker pursues only `pending_command`; a title
    // command it gave up on will never be answered.
    runtime.settle_titles(recovery.pending_command.as_deref());
    if recovery.deferred_intents.is_empty() {
        publish_runtime_with_uncertainties(
            runtime,
            publisher,
            recovery.error(),
            &recovery.terminal_uncertainties,
        )
    } else {
        publish_deferred_runtime(
            runtime,
            publisher,
            &recovery.deferred_intents,
            recovery.error(),
            &recovery.terminal_uncertainties,
        )
    }
}
