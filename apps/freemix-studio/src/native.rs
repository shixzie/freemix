use std::{
    collections::VecDeque,
    fmt,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use eframe::egui;
use fm_client::{
    Client, ClientError, CommandStatus, CommandUncertainty, DisconnectCause, SessionEvent,
    SyncMode, TcpSessionError,
};
use fm_protocol::{
    CommandPayload, CommandResult, DurableGap, EditLockScope, MonitorTap, OverlayBorderPreset,
    OverlayPositionPreset, PlaylistOperation, PlaylistStart, StingerAudioPolicy,
    StingerMissingMediaFallback, WireInputId, WireMessage, WireOutputId, WireRecorderSlot,
    WireStreamTargetId,
};
use fm_types::OutputId;
use fm_ui_egui::{
    CatalogueRefusal, CatalogueRequest, CommandRefusalNotice, ExternalStudioAction, GradeLutFile,
    GradeRefusal, InputAudioStripUpdate, InputMoveDirection, MidiFeedback, OmtSource,
    PlaylistIntent, ReconnectStatus, RecordingAction, StreamAction, StreamGroupAction,
    StudioConnectionStatus, StudioIntent, StudioShell, StudioUiState, TerminalUncertaintyNotice,
    TitleUpdate, external_intent,
};
use fm_ui_model::ClientView;
use fm_ui_model::grade_editor::GradeCommand;
use fm_ui_model::i18n::Msg;
use fm_ui_model::title_editor::{TitleAccess, title_payload};

#[cfg(test)]
use fm_protocol::{AudioMeterChannel, AudioMetersMessage};

use crate::animation;
use crate::osc::{OscAction, OscCounters, OscReceiver, OscSelected};
use crate::{
    ControlTransport, LifecycleState, PreferenceStore, SavedPreferences, StudioConfig,
    StudioRuntime, preferences_path,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(not(test))]
const PEER_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
// Short enough to keep timeout paths quick, yet wide enough that a debug
// build decoding several multi-part monitor frames under parallel-test CPU
// load finishes a command or heartbeat wait well inside it.
#[cfg(test)]
const PEER_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
const IO_POLL_INTERVAL: Duration = Duration::from_millis(25);
#[cfg(not(test))]
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(test)]
const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(25);
/// How often the worker checks the supervised bundle's recorder track
/// documents for an external edit.
const RECORD_TRACK_POLL_INTERVAL: Duration = Duration::from_secs(1);
const REQUEST_CAPACITY: usize = 16;
const DEFERRED_INTENT_CAPACITY: usize = 16;
const STATE_NOTIFICATION_CAPACITY: usize = 1;
const MAX_COMMAND_RECORDS: usize = 8;
/// MIDI controller messages one UI frame hands the console.
const MIDI_EVENTS_PER_FRAME: usize = 256;
/// OSC actions one UI frame turns into intents.
const OSC_ACTIONS_PER_FRAME: usize = 8;
const TERMINAL_UNCERTAINTY_CAPACITY: usize = 8;
static NEXT_WORKER_NONCE: AtomicU64 = AtomicU64::new(1);

/// Opens the cross-platform native Studio window.
///
/// # Errors
///
/// Returns an error when the native event loop or renderer cannot start.
pub fn launch_native(config: StudioConfig) -> Result<(), eframe::Error> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1600.0, 940.0])
            .with_min_inner_size([960.0, 600.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "FreeMix Studio",
        options,
        Box::new(move |creation_context| Ok(Box::new(StudioApp::new(config, creation_context)?))),
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum WorkerRequest {
    Intent(StudioIntent),
    Shutdown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EnqueueError {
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

fn try_enqueue(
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
fn coalesce_adjacent_intent(tail: &mut StudioIntent, incoming: StudioIntent) -> bool {
    match (tail, incoming) {
        (
            StudioIntent::SetManualTransitionPosition { position: current },
            StudioIntent::SetManualTransitionPosition { position },
        ) => {
            *current = position;
            true
        }
        (
            StudioIntent::SetInputAudioStrip {
                input: current_input,
                update: current_update,
            },
            StudioIntent::SetInputAudioStrip { input, update },
        ) if *current_input == input => {
            current_update.gain_millidb = update.gain_millidb.or(current_update.gain_millidb);
            current_update.balance_basis_points = update
                .balance_basis_points
                .or(current_update.balance_basis_points);
            current_update.pan_basis_points =
                update.pan_basis_points.or(current_update.pan_basis_points);
            current_update.muted = update.muted.or(current_update.muted);
            current_update.soloed = update.soloed.or(current_update.soloed);
            current_update.follow_video = update.follow_video.or(current_update.follow_video);
            current_update.delay_samples = update.delay_samples.or(current_update.delay_samples);
            current_update.sends = update.sends.or(current_update.sends);
            true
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
        ) if *current_group == group => {
            *current_gain = gain_millidb;
            *current_muted = muted;
            true
        }
        // A headphone level drag sends the latest level, never a backlog.
        (
            StudioIntent::AudioMixer(
                current @ fm_protocol::AudioMixerOperation::SetMonitorLevel { .. },
            ),
            StudioIntent::AudioMixer(
                incoming @ fm_protocol::AudioMixerOperation::SetMonitorLevel { .. },
            ),
        ) => {
            *current = incoming;
            true
        }
        // An aux bus fader drag sends the latest level of that bus, never
        // a backlog (AU-002, Protocol 2.120).
        (
            current @ StudioIntent::AudioMixer(_),
            StudioIntent::AudioMixer(
                next @ fm_protocol::AudioMixerOperation::SetAuxBusLevel { bus, .. },
            ),
        ) => {
            let same = matches!(
                current,
                StudioIntent::AudioMixer(fm_protocol::AudioMixerOperation::SetAuxBusLevel {
                    bus: current_bus,
                    ..
                }) if *current_bus == bus
            );
            if same {
                *current = StudioIntent::AudioMixer(next);
            }
            same
        }
        // A strip DSP drag sends the latest chain of one target, never a
        // backlog (AU-005); the queued set keeps its place in the drag, so a
        // drag's first set still opens its undo step.
        (
            StudioIntent::AudioMixer(fm_protocol::AudioMixerOperation::SetStripDsp {
                target: current_target,
                chain: current_chain,
                gesture: current_gesture,
            }),
            StudioIntent::AudioMixer(fm_protocol::AudioMixerOperation::SetStripDsp {
                target,
                chain,
                gesture,
            }),
        ) if *current_target == target
            && current_gesture.map(|gesture| gesture.token)
                == gesture.map(|gesture| gesture.token) =>
        {
            *current_chain = chain;
            true
        }
        // One queued display inventory (or capture or system audio devices)
        // request answers every later one.
        (StudioIntent::RequestDisplayInventory, StudioIntent::RequestDisplayInventory)
        | (StudioIntent::RequestCaptureDevices, StudioIntent::RequestCaptureDevices)
        | (StudioIntent::RequestSystemAudioDevices, StudioIntent::RequestSystemAudioDevices)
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
        )
        | (StudioIntent::RequestScreenCaptureTargets, StudioIntent::RequestScreenCaptureTargets) => {
            true
        }
        // The thumbnail feed is latest-wins: the newer on/off replaces one
        // still queued.
        (
            StudioIntent::InputThumbnails { enabled: current },
            StudioIntent::InputThumbnails { enabled: incoming },
        ) => {
            *current = incoming;
            true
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
const fn exceeds_capacity_allowed(intent: &StudioIntent) -> bool {
    matches!(intent, StudioIntent::Title(_))
}

struct PendingIntents {
    intents: VecDeque<StudioIntent>,
}

impl PendingIntents {
    fn new() -> Self {
        Self {
            intents: VecDeque::with_capacity(REQUEST_CAPACITY),
        }
    }

    fn submit(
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

    fn flush(&mut self, sender: &SyncSender<WorkerRequest>) -> Result<(), EnqueueError> {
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

    fn push(&mut self, intent: StudioIntent) -> Result<(), EnqueueError> {
        if let Some(tail) = self.intents.back_mut()
            && coalesce_adjacent_intent(tail, intent.clone())
        {
            return Ok(());
        }
        if self.intents.len() == REQUEST_CAPACITY {
            return Err(EnqueueError::Full);
        }
        self.intents.push_back(intent);
        Ok(())
    }

    /// Empties the queue and returns the title requests it held.
    fn clear(&mut self) -> Vec<u64> {
        self.intents
            .drain(..)
            .filter_map(|intent| intent.title_request())
            .collect()
    }
}

/// How often the monitor list is read again.
const SCREENS_REFRESH: Duration = Duration::from_secs(2);

/// The monitors around winit `$window`, primary first, in points at the
/// console's `$zoom`. A macro because eframe hands out winit's window
/// without Studio depending on winit itself.
macro_rules! screens_of {
    ($window:expr, $zoom:expr) => {{
        let window = $window;
        let zoom: f32 = $zoom;
        let primary = window.primary_monitor();
        let mut monitors: Vec<_> = window.available_monitors().collect();
        if let Some(primary) = primary
            && let Some(index) = monitors.iter().position(|monitor| *monitor == primary)
        {
            let primary = monitors.remove(index);
            monitors.insert(0, primary);
        }
        monitors
            .iter()
            .filter_map(|monitor| {
                let position = monitor.position();
                let size = monitor.size();
                fm_ui_egui::ScreenRect::from_physical(
                    (position.x, position.y),
                    (size.width, size.height),
                    monitor.scale_factor(),
                    zoom,
                )
            })
            .collect::<Vec<_>>()
    }};
}

struct StudioApp {
    shell: StudioShell,
    state: StudioUiState,
    requests: Option<SyncSender<WorkerRequest>>,
    pending_intents: PendingIntents,
    updates: Option<StateUpdates>,
    worker: Option<JoinHandle<()>>,
    shutdown_sent: bool,
    osc: Option<OscReceiver>,
    /// The MIDI controllers this console reads (RC-005).
    midi: Option<crate::midi::MidiReader>,
    /// The HID button panels this console reads (RC-005).
    hid: Option<crate::hid::HidReader>,
    /// Lamp feedback to those controllers.
    midi_output: crate::midi::MidiOutput,
    /// The lamp states last sent, so only changes reach the controllers.
    sent_midi_feedback: Vec<MidiFeedback>,
    /// The LAN's OMT sources for the Add Input form (IN-019).
    omt: crate::omt::OmtDiscovery,
    /// The sources last handed to the shell, so the form only redraws on a
    /// change.
    sent_omt_sources: Vec<OmtSource>,
    osc_rejected: u64,
    osc_notice: Option<String>,
    /// Saves the language, clock, layout, UI scale, and theme for the next
    /// launch.
    preferences: PreferenceStore,
    /// Why the preferences could not be read or saved, shown as a notice.
    preferences_notice: Option<String>,
    /// When the monitor list was last handed to the shell.
    screens_checked: Option<Instant>,
    /// The supervised project bundle, whose LUT files a grade export reads;
    /// `None` when connected to an independent daemon.
    project_bundle: Option<std::path::PathBuf>,
}

impl StudioApp {
    fn new(
        config: StudioConfig,
        creation_context: &eframe::CreationContext<'_>,
    ) -> Result<Self, std::io::Error> {
        let osc = config
            .osc_listen
            .map(|address| OscReceiver::bind(address, creation_context.egui_ctx.clone()))
            .transpose()?;
        let project_bundle = match &config.connection {
            crate::ConnectionConfig::Supervised(supervised) => {
                Some(supervised.project_bundle.clone())
            }
            crate::ConnectionConfig::Existing(_) => None,
        };
        let mut shell = StudioShell::default();
        // The layer designer's copied commands name the supervised show.
        shell.set_project_path(
            project_bundle
                .as_ref()
                .map(|path| path.display().to_string()),
        );
        let env = |name: &str| std::env::var(name).ok();
        let path = preferences_path(env);
        let (saved, preferences_notice) = path.as_deref().map_or_else(
            || (SavedPreferences::default(), None),
            |path| match SavedPreferences::load(path) {
                Ok(saved) => (saved, None),
                Err(error) => (
                    SavedPreferences::default(),
                    Some(format!(
                        "Console preferences not read from {}: {error}",
                        path.display()
                    )),
                ),
            },
        );
        let locale = config.ui.locale_with(&saved, env);
        shell.set_locale(locale);
        // Preferences › Reset to defaults returns to the language the
        // environment selects, as if nothing were saved or flagged.
        shell.set_default_locale(crate::UiPreferences::default().locale(env));
        let layout = saved.layout.clone().unwrap_or_default();
        shell.set_layout(layout.clone());
        shell.set_appearance(saved.appearance());
        shell.set_timeline_snapping(saved.timeline_snapping());
        shell.set_shortcut_key_overrides(saved.shortcut_keys.clone().unwrap_or_default());
        shell.set_console_key_profiles(saved.key_profiles.clone().unwrap_or_default());
        // The first frame already draws at the saved scale.
        creation_context
            .egui_ctx
            .set_zoom_factor(shell.appearance().zoom_factor());
        let preferences = PreferenceStore::new(path, saved, locale, layout, shell.appearance());
        // Popped-out windows restored on the first frame open on a monitor
        // that is still there.
        if let Some(window) = creation_context.winit_window() {
            let zoom = shell.appearance().zoom_factor();
            shell.set_screens(screens_of!(window, zoom));
        }
        let (request_sender, request_receiver) = sync_channel(REQUEST_CAPACITY);
        let repaint_context = creation_context.egui_ctx.clone();
        let (publisher, updates) = state_mailbox(repaint_context);
        let worker = thread::Builder::new()
            .name("freemix-studio-worker".to_owned())
            .spawn(move || {
                run_worker(config, &request_receiver, &publisher);
            })?;
        Ok(Self {
            shell,
            state: StudioUiState::new(StudioConnectionStatus::Launching),
            requests: Some(request_sender),
            pending_intents: PendingIntents::new(),
            updates: Some(updates),
            worker: Some(worker),
            shutdown_sent: false,
            osc,
            midi: Some(crate::midi::MidiReader::start(
                std::path::PathBuf::from(crate::midi::MIDI_ROOT),
                creation_context.egui_ctx.clone(),
            )),
            hid: Some(crate::hid::HidReader::start(
                std::path::PathBuf::from(crate::hid::HID_ROOT),
                creation_context.egui_ctx.clone(),
            )),
            midi_output: crate::midi::MidiOutput::start(),
            sent_midi_feedback: Vec::new(),
            omt: crate::omt::OmtDiscovery::start(),
            sent_omt_sources: Vec::new(),
            osc_rejected: 0,
            osc_notice: None,
            preferences,
            preferences_notice,
            screens_checked: Some(Instant::now()),
            project_bundle,
        })
    }

    fn report_enqueue_error(&mut self, error: EnqueueError) {
        self.state.error = Some(error.to_string());
    }

    fn enqueue_intent(&mut self, intent: StudioIntent) {
        let title_request = intent.title_request();
        let preview = match &intent {
            StudioIntent::TitlePreview(request) => Some(request.request_id.clone()),
            StudioIntent::ScenePreview(request) => Some(request.request_id.clone()),
            StudioIntent::ReplayPreview(request) => Some(request.request_id.clone()),
            StudioIntent::MultiviewFrame(request) => Some(request.request_id.clone()),
            _ => None,
        };
        let result = self
            .requests
            .as_ref()
            .map_or(Err(EnqueueError::Disconnected), |sender| {
                self.pending_intents.submit(sender, intent)
            });
        if let Err(error) = result {
            // The worker will never answer a title command it did not get.
            if let Some(request) = title_request {
                self.shell
                    .receive_title_updates([TitleUpdate::Abandoned { request }]);
            }
            // Nor a grade command: its draft stays, marked not on air.
            self.shell.abandon_grade_requests();
            // An animation draft stays unsaved and is sent again.
            self.shell.abandon_animation_requests();
            if let Some(request_id) = preview {
                if request_id.starts_with("replay-preview") {
                    self.state.error = Some("the Replay multiview request was not sent".into());
                } else if request_id.starts_with("studio-multiview-frame-") {
                    self.state.error = Some("the live multiview frame request was not sent".into());
                } else {
                    self.shell.title_preview_unsent(&request_id);
                }
            }
            self.handle_enqueue_error(error);
        }
    }

    fn flush_pending_intents(&mut self) {
        let result = self
            .requests
            .as_ref()
            .map_or(Err(EnqueueError::Disconnected), |sender| {
                self.pending_intents.flush(sender)
            });
        if let Err(error) = result {
            self.handle_enqueue_error(error);
        }
    }

    fn handle_enqueue_error(&mut self, error: EnqueueError) {
        if error == EnqueueError::Disconnected {
            let abandoned = self.pending_intents.clear();
            self.shell.receive_title_updates(
                abandoned
                    .into_iter()
                    .map(|request| TitleUpdate::Abandoned { request }),
            );
            self.requests.take();
        }
        self.report_enqueue_error(error);
    }

    fn check_worker_health(&mut self) {
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        if !worker.is_finished() {
            return;
        }
        let worker = self.worker.take().expect("worker handle was just checked");
        let failed = worker.join().is_err();
        // Nothing will answer the title or grade commands it was pursuing.
        self.shell.abandon_title_requests();
        self.shell.abandon_grade_requests();
        self.shell.abandon_animation_requests();
        if !self.shutdown_sent {
            reconcile_finished_worker(&mut self.state, &mut self.updates, failed);
        }
    }

    fn send_shutdown(&mut self) {
        if !self.shutdown_sent {
            if let Some(requests) = &self.requests {
                let _ = try_enqueue(requests, WorkerRequest::Shutdown);
            }
            self.shutdown_sent = true;
        }
    }

    /// Sends an OSC fire's intent with its selected input (RC-004): the
    /// input the message numbers, in place of this console's selection
    /// (which the shell's OSC intents already carry). A fire this session
    /// cannot send, or one numbering no input, counts as rejected.
    fn enqueue_osc_fire(&mut self, intent: Option<StudioIntent>, selected: OscSelected) {
        let intent = match (intent, selected) {
            (Some(intent), None) => Some(intent),
            (Some(intent), Some(number)) => {
                osc_input(&self.state, number).map(|input| intent.with_selected_input(input))
            }
            (None, _) => None,
        };
        match intent {
            Some(intent) => self.enqueue_intent(intent),
            None => self.osc_rejected = self.osc_rejected.saturating_add(1),
        }
    }

    /// Hands the console this frame's MIDI controller messages (RC-005):
    /// the ports read, and the notes and controllers its bindings act on.
    fn drain_midi(&mut self) {
        let mut inputs = Vec::new();
        for _ in 0..MIDI_EVENTS_PER_FRAME {
            match self.midi.as_ref().map(crate::midi::MidiReader::try_recv) {
                Some(Ok(crate::midi::MidiEvent::Devices(names))) => {
                    self.shell.set_midi_devices(names);
                }
                Some(Ok(crate::midi::MidiEvent::Input(input))) => inputs.push(input),
                _ => break,
            }
        }
        if inputs.is_empty() {
            return;
        }
        for intent in self.shell.receive_midi(&self.state, &inputs) {
            self.enqueue_intent(intent);
        }
    }

    /// Hands the console this frame's HID button-panel messages (RC-005):
    /// the panels read, and the buttons its bindings act on.
    fn drain_hid(&mut self) {
        let mut inputs = Vec::new();
        for _ in 0..MIDI_EVENTS_PER_FRAME {
            match self.hid.as_ref().map(crate::hid::HidReader::try_recv) {
                Some(Ok(crate::hid::HidEvent::Devices(names))) => {
                    self.shell.set_hid_devices(names);
                }
                Some(Ok(crate::hid::HidEvent::Input(input))) => inputs.push(input),
                _ => break,
            }
        }
        if inputs.is_empty() {
            return;
        }
        for intent in self.shell.receive_hid(&self.state, &inputs) {
            self.enqueue_intent(intent);
        }
    }

    /// Hands the console the OMT sources the LAN browse found (IN-019), only
    /// when the list changed.
    fn drain_omt(&mut self) {
        let sources = self.omt.latest();
        if sources == self.sent_omt_sources.as_slice() {
            return;
        }
        self.sent_omt_sources = sources.to_vec();
        self.shell.set_omt_sources(self.sent_omt_sources.clone());
    }

    /// Sends each bound control's lamp state when it changes (RC-005).
    fn refresh_midi_feedback(&mut self) {
        let feedback = self.shell.midi_feedback(&self.state);
        if feedback == self.sent_midi_feedback {
            return;
        }
        for item in &feedback {
            let changed = self
                .sent_midi_feedback
                .iter()
                .find(|old| old.trigger == item.trigger)
                .is_none_or(|old| old.value != item.value);
            if changed {
                self.midi_output.send(*item);
            }
        }
        self.sent_midi_feedback = feedback;
    }

    #[allow(clippy::too_many_lines)] // one arm per OSC action
    fn drain_osc(&mut self) {
        for drained in 1..=OSC_ACTIONS_PER_FRAME {
            let Some(action) = self.osc.as_ref().and_then(|osc| osc.try_recv().ok()) else {
                break;
            };
            // More may be queued: the next frame drains them, without
            // waiting for a datagram or an unrelated repaint.
            if drained == OSC_ACTIONS_PER_FRAME
                && let Some(osc) = &self.osc
            {
                osc.request_repaint();
            }
            let action = match action {
                // A cue key acts on the Cues panel's list, gated like the
                // panel's own key (RC-017).
                OscAction::Cue(key, selected) => {
                    let intent = self.shell.cue_key_intent(&self.state, key);
                    self.enqueue_osc_fire(intent, selected);
                    continue;
                }
                // A list-addressed cue key (RC-017) names its list by 1-based
                // project order, whether or not the Cues panel shows it.
                OscAction::CueList(key, number, selected) => {
                    let list = usize::try_from(number.get())
                        .ok()
                        .and_then(|number| number.checked_sub(1))
                        .and_then(|index| {
                            self.state
                                .project_state
                                .as_ref()
                                .and_then(|project| project.cue_lists().get(index))
                                .map(|list| list.id)
                        });
                    let intent = list
                        .and_then(|list| self.shell.cue_list_key_intent(&self.state, list, key));
                    self.enqueue_osc_fire(intent, selected);
                    continue;
                }
                // A per-cue key (RC-017) fires or arms one cue by its 1-based
                // position in a list named by 1-based project order.
                OscAction::CueAt(key, list_number, cue_number, selected) => {
                    let list = usize::try_from(list_number.get())
                        .ok()
                        .and_then(|number| number.checked_sub(1))
                        .and_then(|index| {
                            self.state
                                .project_state
                                .as_ref()
                                .and_then(|project| project.cue_lists().get(index))
                                .map(|list| list.id)
                        });
                    let cue = usize::try_from(cue_number.get()).ok();
                    let intent = match (list, cue) {
                        (Some(list), Some(cue)) => {
                            self.shell.cue_at_key_intent(&self.state, list, cue, key)
                        }
                        _ => None,
                    };
                    self.enqueue_osc_fire(intent, selected);
                    continue;
                }
                // A project shortcut fires under its key's gates (RC-004);
                // one this session cannot fire is announced.
                OscAction::User(name, selected, value) => {
                    let intent =
                        self.shell
                            .user_shortcut_osc_intent(&self.state, name.as_str(), value);
                    self.enqueue_osc_fire(intent, selected);
                    continue;
                }
                // A page step names its paged input by 1-based bank position
                // (IN-014); an absent input is refused like a malformed fire.
                OscAction::Page(number, navigation) => {
                    match osc_input(&self.state, number) {
                        Some(input) => {
                            self.enqueue_intent(StudioIntent::PageNavigate { input, navigation });
                        }
                        None => self.osc_rejected = self.osc_rejected.saturating_add(1),
                    }
                    continue;
                }
                OscAction::SelectPreview(number) => ExternalStudioAction::SelectPreview(number),
                OscAction::Cut => ExternalStudioAction::Cut,
                OscAction::Fade => ExternalStudioAction::Fade,
                OscAction::AlphaFade => ExternalStudioAction::AlphaFade,
                OscAction::Slide => ExternalStudioAction::Slide,
                OscAction::Zoom => ExternalStudioAction::Zoom,
                OscAction::Wipe => ExternalStudioAction::Wipe,
                OscAction::FadeToBlack { active } => ExternalStudioAction::FadeToBlack { active },
                OscAction::StartManualTransition(effect) => {
                    ExternalStudioAction::StartManualTransition(effect)
                }
                OscAction::SetManualTransitionPosition(position) => {
                    ExternalStudioAction::SetManualTransitionPosition(position)
                }
                OscAction::CommitManualTransition => ExternalStudioAction::CommitManualTransition,
                OscAction::CancelManualTransition => ExternalStudioAction::CancelManualTransition,
            };
            let intent = external_intent(
                &self.state,
                action,
                self.shell.transition_duration_frames(),
                self.shell.fade_to_black_duration_frames(),
            );
            if let Some(intent) = intent {
                self.enqueue_intent(intent);
            } else {
                self.osc_rejected = self.osc_rejected.saturating_add(1);
            }
        }
        if let Some(osc) = &self.osc {
            let counters = osc.counters();
            let rejected = counters.rejected.saturating_add(self.osc_rejected);
            if let Some(notice) = osc_notice(counters, rejected, osc.is_listening()) {
                self.osc_notice = Some(notice);
            }
            self.state.external_notice = self.osc_notice.clone();
        }
    }
}

/// The OSC line of the console's external notice: a stopped listener
/// first, then receive errors it retried, then dropped datagrams.
fn osc_notice(counters: OscCounters, rejected: u64, listening: bool) -> Option<String> {
    if !listening {
        Some("OSC listener stopped".to_owned())
    } else if counters.failed > 0 {
        Some(format!("OSC receive errors={} (retrying)", counters.failed))
    } else if counters.malformed > 0 || rejected > 0 || counters.overflow > 0 {
        Some(format!(
            "OSC malformed={} rejected={} overflow={}",
            counters.malformed, rejected, counters.overflow
        ))
    } else {
        None
    }
}

impl eframe::App for StudioApp {
    fn logic(&mut self, context: &egui::Context, frame: &mut eframe::Frame) {
        // Monitors come and go; windows opened later use the current ones.
        let now = Instant::now();
        if self
            .screens_checked
            .is_none_or(|checked| now.saturating_duration_since(checked) >= SCREENS_REFRESH)
            && let Some(window) = frame.winit_window()
        {
            let zoom = context.zoom_factor();
            self.shell.set_screens(screens_of!(window, zoom));
            self.screens_checked = Some(now);
        }
        if let Some(updates) = &self.updates
            && let Some(mut state) = updates.try_recv()
        {
            self.shell
                .receive_title_updates(std::mem::take(&mut state.title_updates));
            self.state = state;
            crate::animation::publish_title_designs(&mut self.shell, &self.state);
        }
        #[cfg(feature = "capture-meter-signal")]
        crate::capture_signal::inject(&mut self.state);
        self.check_worker_health();
        self.drain_osc();
        self.drain_midi();
        self.drain_hid();
        self.drain_omt();
        self.refresh_midi_feedback();
        if self.state.external_notice.is_none() {
            self.state
                .external_notice
                .clone_from(&self.preferences_notice);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.flush_pending_intents();
        // The console keys answer the key profile chosen in Preferences.
        self.shell.sync_console_keymap(&mut self.state);
        for intent in self.shell.draw(ui, &self.state) {
            self.enqueue_intent(intent);
        }
        for request in self.shell.take_grade_lut_requests() {
            let file = read_grade_lut(&request.path);
            if let Some(intent) = self.shell.receive_grade_lut_file(request, file) {
                self.enqueue_intent(intent);
            }
        }
        for request in self.shell.take_preset_file_requests() {
            let answer = crate::preset_files::carry_out(&request, self.project_bundle.as_deref());
            for intent in self
                .shell
                .receive_preset_file(&self.state, &request, answer)
            {
                self.enqueue_intent(intent);
            }
        }

        // Written once the operator stops changing them (a splitter or a
        // window being dragged changes the layout every frame).
        let now = Instant::now();
        self.preferences
            .note_timeline_snapping(now, self.shell.timeline_snapping());
        self.preferences
            .note_shortcut_keys(now, self.shell.shortcut_key_overrides());
        self.preferences
            .note_key_profiles(now, self.shell.console_key_profiles());
        self.preferences
            .note_safe_area_guides(now, self.shell.safe_area_guides());
        match self.preferences.observe_at(
            now,
            self.shell.locale(),
            self.shell.layout(),
            self.shell.appearance(),
        ) {
            Ok(None) => {}
            Ok(Some(wait)) => ui.ctx().request_repaint_after(wait),
            Err(error) => {
                self.preferences_notice = Some(format!("Console preferences not saved: {error}"));
                ui.ctx().request_repaint_after(crate::SAVE_DELAY);
            }
        }
    }

    fn on_exit(&mut self) {
        // Whatever changed in the last moments is saved too.
        self.preferences
            .note_timeline_snapping(Instant::now(), self.shell.timeline_snapping());
        self.preferences
            .note_shortcut_keys(Instant::now(), self.shell.shortcut_key_overrides());
        self.preferences
            .note_key_profiles(Instant::now(), self.shell.console_key_profiles());
        self.preferences
            .note_safe_area_guides(Instant::now(), self.shell.safe_area_guides());
        if let Err(error) = self.preferences.observe(
            self.shell.locale(),
            self.shell.layout(),
            self.shell.appearance(),
        ) {
            eprintln!("freemix-studio: console preferences not saved: {error}");
        }
        self.send_shutdown();
        if let Some(osc) = self.osc.take() {
            let _ = osc.shutdown();
        }
    }
}

impl Drop for StudioApp {
    fn drop(&mut self) {
        self.send_shutdown();
        self.requests.take();
        if let Some(osc) = self.osc.take() {
            let _ = osc.shutdown();
        }
        self.updates.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Reads one `.cube` file for a Colour window LUT import, refusing files
/// larger than one `grade_lut_import` command carries before reading them.
fn read_grade_lut(path: &std::path::Path) -> GradeLutFile {
    let limit = fm_protocol::MAX_GRADE_LUT_IMPORT_BYTES as u64;
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.len() > limit => {
            return GradeLutFile::TooLarge {
                bytes: metadata.len(),
            };
        }
        Ok(_) => {}
        Err(error) => return GradeLutFile::Unreadable(error.to_string()),
    }
    match std::fs::read(path) {
        Ok(bytes) if bytes.len() as u64 > limit => GradeLutFile::TooLarge {
            bytes: bytes.len() as u64,
        },
        Ok(bytes) => String::from_utf8(bytes).map_or(GradeLutFile::NotText, GradeLutFile::Text),
        Err(error) => GradeLutFile::Unreadable(error.to_string()),
    }
}

/// Settles the UI state once the worker thread has finished without a
/// requested shutdown. The worker's last publication (such as a startup
/// failure) can land between this frame's mailbox read and the finish check,
/// so it is drained before the mailbox is dropped; otherwise its specific
/// error would be replaced by a generic one.
fn reconcile_finished_worker(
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
const MAX_QUEUED_REFUSALS: usize = 32;

struct StatePublisher {
    latest: Arc<Mutex<Option<StudioUiState>>>,
    sender: SyncSender<()>,
    repaint_context: egui::Context,
}

struct StateUpdates {
    latest: Arc<Mutex<Option<StudioUiState>>>,
    receiver: Receiver<()>,
}

fn state_mailbox(repaint_context: egui::Context) -> (StatePublisher, StateUpdates) {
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
    fn publish(&self, mut state: StudioUiState) -> bool {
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
    fn try_recv(&self) -> Option<StudioUiState> {
        self.receiver.try_recv().ok()?;
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

#[derive(Debug)]
struct IdempotencyKeys {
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

fn worker_nonce() -> String {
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
struct ReconnectWait {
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
enum WorkerFailure {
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
struct WorkerRecovery {
    pending_command: Option<String>,
    deferred_intents: VecDeque<StudioIntent>,
    reconnect_wait: Option<ReconnectWait>,
    visible_error: Option<String>,
    realization_uncertain: bool,
    deferred_rejections: usize,
    // Never evicted during a worker lifetime; restart is the explicit clear operation.
    terminal_uncertainties: Vec<TerminalUncertaintyNotice>,
}

impl WorkerRecovery {
    fn new(visible_error: Option<String>, reconnect_wait: Option<ReconnectWait>) -> Self {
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

fn join_errors(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first}; {second}")),
        (Some(first), None) => Some(first),
        (None, second) => second,
    }
}

fn combined_error(transient: Option<String>, deferred_rejections: usize) -> Option<String> {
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

fn cancellation_requested(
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

fn connect_worker(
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

fn reconnect_worker(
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

fn start_worker_runtime(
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

fn startup_failure_message(error: &crate::StudioError, deferred_rejections: usize) -> String {
    combined_error(
        Some(format!("Studio startup failed: {error}")),
        deferred_rejections,
    )
    .expect("startup failure always has an error")
}

fn initialize_worker(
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
fn run_worker(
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
fn handle_preview_request(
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
        if !recovery.active() {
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
fn handle_worker_intent(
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

fn flush_worker(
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

fn handle_worker_timeout(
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

fn resume_pending_command(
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
fn handle_heartbeat_timeout(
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
const fn carries_base_revision(intent: &StudioIntent) -> bool {
    matches!(
        intent,
        StudioIntent::Title(_)
            | StudioIntent::TitleAnimation(_)
            | StudioIntent::SceneAnimation(_)
            | StudioIntent::AnimationPreset(_)
            | StudioIntent::SceneLayer(_)
    )
}

fn begin_intent(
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

fn resolve_input_audio_strip(
    view: Option<&ClientView>,
    input: fm_types::InputId,
    update: InputAudioStripUpdate,
) -> Result<CommandPayload, String> {
    let view =
        view.ok_or_else(|| "Cannot edit audio before project state is synchronized".to_owned())?;
    let strip = view
        .input_audio_strips
        .iter()
        .find(|strip| strip.input == input)
        .ok_or_else(|| "Cannot edit audio: input is no longer available".to_owned())?;
    Ok(CommandPayload::SetInputAudioStrip {
        pan_basis_points: update.pan_basis_points.unwrap_or(strip.pan_basis_points),
        input: WireInputId::from_domain(input),
        gain_millidb: update.gain_millidb.unwrap_or(strip.gain_millidb),
        balance_basis_points: update
            .balance_basis_points
            .unwrap_or(strip.balance_basis_points),
        muted: update.muted.unwrap_or(strip.muted),
        soloed: update.soloed.unwrap_or(strip.soloed),
        follow_video: update.follow_video.unwrap_or(strip.follow_video),
        delay_samples: update.delay_samples.unwrap_or(strip.delay_samples),
        sends: update.sends.unwrap_or(strip.sends),
    })
}

fn resolve_input_move(
    view: Option<&ClientView>,
    input: fm_types::InputId,
    direction: InputMoveDirection,
) -> Result<CommandPayload, String> {
    let view = view
        .ok_or_else(|| "Cannot reorder inputs before project state is synchronized".to_owned())?;
    let index = view
        .inputs
        .iter()
        .position(|candidate| *candidate == input)
        .ok_or_else(|| "Cannot reorder inputs: input is no longer available".to_owned())?;
    let neighbor = match direction {
        InputMoveDirection::Up => index.checked_sub(1),
        InputMoveDirection::Down => (index + 1 < view.inputs.len()).then_some(index + 1),
    }
    .ok_or_else(|| "Cannot reorder inputs: input is already at the edge".to_owned())?;
    let mut inputs = view.inputs.clone();
    inputs.swap(index, neighbor);
    Ok(CommandPayload::ReorderInputs {
        inputs: inputs.into_iter().map(WireInputId::from_domain).collect(),
    })
}

/// Resolves a stream action against the latest confirmed roster so a target
/// removed after the click is reported instead of sent.
fn resolve_stream_action(
    view: Option<&ClientView>,
    action: StreamAction,
) -> Result<CommandPayload, String> {
    let view = view
        .ok_or_else(|| "Cannot control a stream before project state is synchronized".to_owned())?;
    let target = action.target();
    if !view
        .streams
        .iter()
        .any(|stream| stream.target == target.get())
    {
        return Err("Stream target no longer exists".to_owned());
    }
    Ok(match action {
        StreamAction::Start(target) => CommandPayload::StreamStart { target },
        StreamAction::Stop(target) => CommandPayload::StreamStop { target },
        StreamAction::Retry(target) => CommandPayload::StreamRetry { target },
    })
}

/// Resolves Start all / Stop all against the latest confirmed roster.
fn resolve_stream_group(
    view: Option<&ClientView>,
    action: StreamGroupAction,
) -> Result<CommandPayload, String> {
    let view = view
        .ok_or_else(|| "Cannot control streams before project state is synchronized".to_owned())?;
    if view.streams.is_empty() {
        return Err("No stream targets are configured".to_owned());
    }
    Ok(match action {
        StreamGroupAction::StartAll => CommandPayload::StreamStartAll,
        StreamGroupAction::StopAll => CommandPayload::StreamStopAll,
    })
}

/// Resolves a destination add or edit against the latest confirmed view: its
/// output must still exist.
fn resolve_set_stream_target(
    view: Option<&ClientView>,
    target: WireStreamTargetId,
    config: Box<fm_protocol::StreamTargetConfig>,
    stream_key: fm_protocol::SecretEdit,
    srt_passphrase: fm_protocol::SecretEdit,
) -> Result<CommandPayload, String> {
    let view = view.ok_or_else(|| {
        "Cannot configure a stream target before project state is synchronized".to_owned()
    })?;
    if !view
        .outputs
        .iter()
        .any(|output| output.output == config.output.to_domain())
    {
        return Err("Stream target output no longer exists".to_owned());
    }
    Ok(CommandPayload::SetStreamTarget {
        target,
        config,
        stream_key,
        srt_passphrase,
        position: None,
    })
}

/// Resolves a destination removal against the latest confirmed view.
fn resolve_remove_stream_target(
    view: Option<&ClientView>,
    target: WireStreamTargetId,
) -> Result<CommandPayload, String> {
    let view = view.ok_or_else(|| {
        "Cannot remove a stream target before project state is synchronized".to_owned()
    })?;
    if view.stream_target(target.get()).is_none()
        && !view
            .streams
            .iter()
            .any(|stream| stream.target == target.get())
    {
        return Err("Stream target no longer exists".to_owned());
    }
    Ok(CommandPayload::RemoveStreamTarget { target })
}

/// Studio's descriptor for a Stinger slot that has no configuration yet.
const DEFAULT_STINGER_PRELOAD: bool = true;
const DEFAULT_STINGER_AUDIO_POLICY: StingerAudioPolicy = StingerAudioPolicy::MixWithProgram;
const DEFAULT_STINGER_FALLBACK: StingerMissingMediaFallback = StingerMissingMediaFallback::Cut;

/// Resolves a media assignment from the latest confirmed slot: a configured
/// slot keeps every other setting, an unconfigured slot gets Studio defaults.
fn resolve_stinger_assignment(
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

fn desired_overlay(
    view: Option<&ClientView>,
    channel: fm_protocol::WireOverlayChannelId,
) -> Result<&fm_ui_model::OverlayStatus, String> {
    let view =
        view.ok_or_else(|| "Cannot edit overlay before project state is synchronized".to_owned())?;
    let overlay = view
        .desired_overlays
        .iter()
        .find(|overlay| overlay.channel == channel.number())
        .ok_or_else(|| "Cannot edit overlay: channel is no longer available".to_owned())?;
    Ok(overlay)
}

fn desired_overlay_output_included(
    view: Option<&ClientView>,
    channel: fm_protocol::WireOverlayChannelId,
    output: OutputId,
) -> Result<bool, String> {
    let view =
        view.ok_or_else(|| "Cannot edit overlay before project state is synchronized".to_owned())?;
    let overlay = desired_overlay(Some(view), channel)?;
    if !view
        .outputs
        .iter()
        .any(|candidate| candidate.output == output)
    {
        return Err("Cannot edit overlay: output is no longer available".to_owned());
    }
    Ok(overlay.included_outputs.contains(&output))
}

#[allow(clippy::too_many_lines)]
fn consume_command_sequence(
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
struct CommandPublication<'a> {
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

fn count_record(consumed: &mut usize) -> Result<(), WorkerFailure> {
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
fn receive_command_event(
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

fn require_snapshot_reconnect(runtime: &mut StudioRuntime) -> Result<ReconnectWait, WorkerFailure> {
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
fn disconnect_cause_text(cause: DisconnectCause) -> &'static str {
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
const fn connection_loss_cause(error: &crate::StudioError) -> Option<DisconnectCause> {
    match error {
        crate::StudioError::Session(TcpSessionError::Disconnected { cause, .. }) => Some(*cause),
        _ => None,
    }
}

/// `{context}: {error}`, or just the operator sentence when the error is a
/// lost connection.
fn failure_text(context: &str, error: &crate::StudioError) -> String {
    connection_loss_cause(error).map_or_else(
        || format!("{context}: {error}"),
        |cause| disconnect_cause_text(cause).to_owned(),
    )
}

fn worker_error(context: &str, error: &crate::StudioError) -> WorkerFailure {
    let message = failure_text(context, error);
    if is_resync_failure(error) {
        WorkerFailure::Resync(message)
    } else if is_transport_failure(error) {
        WorkerFailure::Transport(message)
    } else {
        WorkerFailure::Fatal(message)
    }
}

const fn is_transport_failure(error: &crate::StudioError) -> bool {
    matches!(
        error,
        crate::StudioError::Session(
            TcpSessionError::Disconnected { .. }
                | TcpSessionError::Cancelled { .. }
                | TcpSessionError::Client(ClientError::InvalidHeartbeatAcknowledgement(_))
        )
    )
}

const fn is_resync_failure(error: &crate::StudioError) -> bool {
    matches!(
        error,
        crate::StudioError::Client(ClientError::ResyncRequired { .. })
            | crate::StudioError::Session(
                TcpSessionError::ResyncRequired(_)
                    | TcpSessionError::Client(ClientError::ResyncRequired { .. })
            )
    )
}

const fn is_recoverable_failure(error: &crate::StudioError) -> bool {
    is_transport_failure(error) || is_resync_failure(error)
}

fn unexpected_failure(expected: &str, event: &SessionEvent) -> WorkerFailure {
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

fn result_id(result: &CommandResult) -> &str {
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
fn intent_payload(
    intent: StudioIntent,
    view: Option<&ClientView>,
) -> Result<CommandPayload, String> {
    let payload = match intent {
        StudioIntent::RenameInput { input, name } => {
            let view = view.ok_or_else(|| "Project state is not synchronized".to_owned())?;
            if !view.inputs.contains(&input) {
                return Err("Input no longer exists".to_owned());
            }
            CommandPayload::RenameInput {
                input: WireInputId::from_domain(input),
                name,
            }
        }
        StudioIntent::MoveInput { input, direction } => {
            return resolve_input_move(view, input, direction);
        }
        StudioIntent::SetInputFreeze { input, frozen } => CommandPayload::SetInputFreeze {
            input: WireInputId::from_domain(input),
            frozen,
        },
        StudioIntent::SetTitleRow {
            input,
            base_revision,
            require,
            values,
            keep_live,
        } => CommandPayload::SetTitleRow {
            input: WireInputId::from_domain(input),
            base_revision,
            require,
            values,
            keep_live,
        },
        StudioIntent::StageTitlePreview {
            input,
            values,
            policy,
        } => CommandPayload::TitlePreview {
            input: WireInputId::from_domain(input),
            operation: fm_protocol::TitlePreviewOperation::Stage { policy, values },
        },
        StudioIntent::CommitTitlePreview {
            input,
            base_revision,
            require,
        } => CommandPayload::TitlePreview {
            input: WireInputId::from_domain(input),
            operation: fm_protocol::TitlePreviewOperation::Commit {
                base_revision,
                require,
            },
        },
        StudioIntent::DiscardTitlePreview { input } => CommandPayload::TitlePreview {
            input: WireInputId::from_domain(input),
            operation: fm_protocol::TitlePreviewOperation::Discard,
        },
        StudioIntent::RequestTitlePreviewState { .. } => {
            return Err("A title preview state read is not a command".to_owned());
        }
        StudioIntent::TitleRowCursor { .. } => {
            return Err("A title row cursor request is not a command".to_owned());
        }
        StudioIntent::InitScoreboard {
            input,
            preset,
            home_name,
            home_abbreviation,
            away_name,
            away_abbreviation,
        } => CommandPayload::Scoreboard {
            input: WireInputId::from_domain(input),
            operation: fm_protocol::ScoreboardOperation::Init {
                preset,
                home_name,
                home_abbreviation,
                away_name,
                away_abbreviation,
            },
        },
        StudioIntent::ScoreboardAction {
            input,
            expected_revision,
            entries,
        } => CommandPayload::Scoreboard {
            input: WireInputId::from_domain(input),
            operation: fm_protocol::ScoreboardOperation::Action {
                expected_revision,
                entries,
            },
        },
        StudioIntent::RequestScoreboardState { .. } => {
            return Err("A scoreboard state read is not a command".to_owned());
        }
        StudioIntent::SetCrawlTexts { input, texts } => CommandPayload::Crawl {
            input: WireInputId::from_domain(input),
            operation: fm_protocol::CrawlOperation::SetTexts { texts },
        },
        StudioIntent::SetCrawlDocument { input, document } => CommandPayload::Crawl {
            input: WireInputId::from_domain(input),
            operation: fm_protocol::CrawlOperation::SetDocument { document },
        },
        StudioIntent::RequestCrawlState { .. } => {
            return Err("A crawl state read is not a command".to_owned());
        }
        StudioIntent::RequestMultiviewState
        | StudioIntent::SetMultiview { .. }
        | StudioIntent::ClearMultiview { .. }
        | StudioIntent::MultiviewFrame(_)
        | StudioIntent::MultiviewPreview { .. } => {
            return Err("A multiview request is not a command".to_owned());
        }
        StudioIntent::SetAliasEffects { input, effects } => CommandPayload::SetAliasEffects {
            input: WireInputId::from_domain(input),
            effects,
        },
        StudioIntent::RequestAliasEffects { .. } => {
            return Err("An alias-effects read is not a command".to_owned());
        }
        StudioIntent::SetInputVideoDelay { input, frames } => CommandPayload::SetInputVideoDelay {
            input: WireInputId::from_domain(input),
            frames,
        },
        StudioIntent::SetSafeAreaGuides { guides } => CommandPayload::SetSafeAreaGuides { guides },
        StudioIntent::SetInputAudioStrip { input, update } => {
            return resolve_input_audio_strip(view, input, update);
        }
        StudioIntent::SetAudioStripLabel { input, label } => {
            CommandPayload::AudioMixer(fm_protocol::AudioMixerOperation::SetLabel {
                input: WireInputId::from_domain(input),
                label,
            })
        }
        StudioIntent::SetAudioStripGroup { input, group } => {
            CommandPayload::AudioMixer(fm_protocol::AudioMixerOperation::SetGroup {
                input: WireInputId::from_domain(input),
                group,
            })
        }
        StudioIntent::RenameAudioGroup { group, name } => {
            CommandPayload::AudioMixer(fm_protocol::AudioMixerOperation::RenameGroup {
                group,
                name,
            })
        }
        StudioIntent::SetAudioGroupLevel {
            group,
            gain_millidb,
            muted,
        } => CommandPayload::AudioMixer(fm_protocol::AudioMixerOperation::SetGroupLevel {
            group,
            gain_millidb,
            muted,
        }),
        StudioIntent::AudioMixer(operation) => CommandPayload::AudioMixer(operation),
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
        StudioIntent::SelectPreview(input) => CommandPayload::SelectPreview {
            input: WireInputId::from_domain(input),
        },
        StudioIntent::Cut => CommandPayload::Cut,
        StudioIntent::Fade { duration_frames } => CommandPayload::Fade { duration_frames },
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
        StudioIntent::TakeOverlay { channel, source } => CommandPayload::TakeOverlay {
            channel,
            source: WireInputId::from_domain(source),
        },
        StudioIntent::UpdateOverlay { channel, source } => CommandPayload::UpdateOverlay {
            channel,
            source: WireInputId::from_domain(source),
        },
        StudioIntent::OverlayOff { channel } => CommandPayload::OverlayOff { channel },
        StudioIntent::CycleOverlayTransition {
            channel,
            duration_frames,
        } => {
            let overlay = desired_overlay(view, channel)?;
            CommandPayload::ConfigureOverlayTransition {
                channel,
                transition: fm_ui_egui::next_overlay_transition(overlay.transition),
                duration_frames,
            }
        }
        StudioIntent::SetOverlayTransition {
            channel,
            transition,
            duration_frames,
        } => {
            desired_overlay(view, channel)?;
            CommandPayload::ConfigureOverlayTransition {
                channel,
                transition,
                duration_frames,
            }
        }
        StudioIntent::CycleOverlayPosition { channel } => {
            let overlay = desired_overlay(view, channel)?;
            CommandPayload::ConfigureOverlayAppearance {
                channel,
                position: match overlay.position {
                    OverlayPositionPreset::FullFrame => OverlayPositionPreset::TopLeft,
                    OverlayPositionPreset::TopLeft => OverlayPositionPreset::TopRight,
                    OverlayPositionPreset::TopRight => OverlayPositionPreset::BottomLeft,
                    OverlayPositionPreset::BottomLeft => OverlayPositionPreset::BottomRight,
                    OverlayPositionPreset::BottomRight => OverlayPositionPreset::FullFrame,
                },
                border: overlay.border,
            }
        }
        StudioIntent::CycleOverlayBorder { channel } => {
            let overlay = desired_overlay(view, channel)?;
            CommandPayload::ConfigureOverlayAppearance {
                channel,
                position: overlay.position,
                border: match overlay.border {
                    OverlayBorderPreset::None => OverlayBorderPreset::ThinWhite,
                    OverlayBorderPreset::ThinWhite => OverlayBorderPreset::ThickWhite,
                    OverlayBorderPreset::ThickWhite => OverlayBorderPreset::None,
                },
            }
        }
        StudioIntent::QueueOverlay { channel, source } => CommandPayload::QueueOverlay {
            channel,
            source: WireInputId::from_domain(source),
        },
        StudioIntent::TakeNextOverlay { channel } => CommandPayload::TakeNextOverlay { channel },
        StudioIntent::ToggleOverlayOutput { channel, output } => {
            let included = desired_overlay_output_included(view, channel, output)?;
            CommandPayload::SetOverlayOutputInclusion {
                channel,
                output: WireOutputId::from_domain(output),
                included: !included,
            }
        }
        StudioIntent::Wipe { duration_frames } => CommandPayload::Wipe { duration_frames },
        StudioIntent::FadeToBlack {
            active,
            duration_frames,
        } => CommandPayload::FadeToBlack {
            active,
            duration_frames,
        },
        StudioIntent::ToggleFadeToBlack { duration_frames } => {
            let view = view.ok_or_else(|| "Project state is not synchronized".to_owned())?;
            CommandPayload::FadeToBlack {
                active: !view.switcher.desired_fade_to_black.target_active,
                duration_frames,
            }
        }
        StudioIntent::Recording(action) => match action {
            RecordingAction::Start(recorder) => CommandPayload::RecordStart { recorder },
            RecordingAction::Stop(recorder) => CommandPayload::RecordStop { recorder },
        },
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
        StudioIntent::StartManualTransition { kind } => {
            CommandPayload::StartManualTransition { kind }
        }
        StudioIntent::SetManualTransitionPosition { position } => {
            CommandPayload::SetManualTransitionPosition { position }
        }
        StudioIntent::CommitManualTransition => CommandPayload::CommitManualTransition,
        StudioIntent::CancelManualTransition => CommandPayload::CancelManualTransition,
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
            let view = view.ok_or_else(|| "Project state is not synchronized".to_owned())?;
            if view.inputs.contains(&input) {
                return Err(format!(
                    "Input {input} already exists; open Add input again for a fresh id"
                ));
            }
            CommandPayload::AddInput {
                input: WireInputId::from_domain(input),
                name,
                source,
            }
        }
        StudioIntent::Title(command) => title_payload(&command)
            .map_err(|error| format!("Cannot send title command: {error}"))?,
        StudioIntent::SetTitleFieldExposure {
            input,
            field,
            exposed,
        } => CommandPayload::SetTitleFieldExposure {
            input: WireInputId::from_domain(input),
            field,
            exposed,
        },
        StudioIntent::Playlist(intent) => playlist_payload(intent),
        StudioIntent::Cue(intent) => cue_payload(intent),
        StudioIntent::Script(intent) => script_payload(intent),
        StudioIntent::Shortcut(intent) => shortcut_payload(intent),
        StudioIntent::Media { input, operation } => {
            if let Some(view) = view
                && !view.inputs.contains(&input)
            {
                return Err("Input no longer exists".to_owned());
            }
            CommandPayload::Media {
                input: WireInputId::from_domain(input),
                operation,
            }
        }
        StudioIntent::MediaList { input, operation } => {
            // A creation names a fresh input; every other operation an
            // existing one.
            let creates = matches!(operation, fm_protocol::MediaListOperation::Create { .. });
            if let Some(view) = view
                && view.inputs.contains(&input) == creates
            {
                return Err(if creates {
                    format!("Input {input} already exists; open Add input again for a fresh id")
                } else {
                    "Input no longer exists".to_owned()
                });
            }
            CommandPayload::MediaList {
                input: WireInputId::from_domain(input),
                operation,
            }
        }
        StudioIntent::PagedPage(_) => {
            return Err("A document page request is not a command".to_owned());
        }
        StudioIntent::Grade(command) => command.payload(),
        StudioIntent::TitleAnimation(payload)
        | StudioIntent::SceneAnimation(payload)
        | StudioIntent::AnimationPreset(payload) => payload,
        StudioIntent::SceneLayer(edit) => CommandPayload::SceneLayer(edit),
        StudioIntent::TitlePreview(_)
        | StudioIntent::ScenePreview(_)
        | StudioIntent::ReplayPreview(_)
        | StudioIntent::AudioPluginStatus(_) => {
            return Err("An exact preview request is not a command".to_owned());
        }
        StudioIntent::RequestDisplayInventory => {
            return Err("A display inventory request is not a command".to_owned());
        }
        StudioIntent::RequestCaptureDevices => {
            return Err("A capture devices request is not a command".to_owned());
        }
        StudioIntent::RequestSystemAudioDevices => {
            return Err("A system audio devices request is not a command".to_owned());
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
        StudioIntent::CaptureFrozenStill { .. } => {
            return Err("A frozen-still capture is not a command".to_owned());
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
            return Err("A screen capture targets request is not a command".to_owned());
        }
        StudioIntent::PickScreenCapture { .. } => {
            return Err("A screen capture pick request is not a command".to_owned());
        }
        StudioIntent::InputThumbnails { .. } => {
            return Err("An input thumbnail subscription is not a command".to_owned());
        }
        StudioIntent::RequestSlideshowSlides { .. } => {
            return Err("A slideshow slides request is not a command".to_owned());
        }
        StudioIntent::PageNavigate { input, navigation } => {
            if let Some(view) = view
                && !view.inputs.contains(&input)
            {
                return Err("Input no longer exists".to_owned());
            }
            CommandPayload::PageNavigate {
                input: WireInputId::from_domain(input),
                navigation,
            }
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
            let view = view.ok_or_else(|| "Project state is not synchronized".to_owned())?;
            if !view.inputs.contains(&input) {
                return Err("Input no longer exists".to_owned());
            }
            CommandPayload::RemoveInput {
                input: WireInputId::from_domain(input),
            }
        }
        StudioIntent::InputLifecycle(operation) => {
            let view = view.ok_or_else(|| "Project state is not synchronized".to_owned())?;
            check_input_lifecycle(view, &operation)?;
            CommandPayload::InputLifecycle(operation)
        }
    };
    Ok(payload)
}

/// Refuses an input lifecycle command whose inputs the latest state
/// contradicts before sending it: an edited, duplicated, or removed input
/// that no longer exists, or a new input whose identifier is already used.
fn check_input_lifecycle(
    view: &ClientView,
    operation: &fm_protocol::InputLifecycleOperation,
) -> Result<(), String> {
    use fm_protocol::InputLifecycleOperation as Op;
    let exists = |input: &WireInputId| view.inputs.contains(&input.to_domain());
    let (existing, fresh): (Vec<&WireInputId>, Vec<&WireInputId>) = match operation {
        Op::Duplicate { source, input, .. } => (vec![source], vec![input]),
        Op::ReplaceSource { input, .. }
        | Op::SetCategory { input, .. }
        | Op::SetColor { input, .. }
        | Op::SetPaused { input, .. }
        | Op::SetClosed { input, .. } => (vec![input], Vec::new()),
        Op::SetCategories { .. } => (Vec::new(), Vec::new()),
        Op::Import { items } => (Vec::new(), items.iter().map(|item| &item.input).collect()),
        Op::RemoveInputs { inputs } => (inputs.iter().collect(), Vec::new()),
    };
    if !existing.into_iter().all(exists) {
        return Err("Input no longer exists".to_owned());
    }
    if let Some(input) = fresh.into_iter().find(|input| exists(input)) {
        return Err(format!(
            "Input {} already exists; try again for a fresh id",
            input.to_domain()
        ));
    }
    Ok(())
}

/// The protocol command for one Playlist tab action. Starts are immediate;
/// the tab offers no scheduled start.
/// The protocol command for one Cues tab action (RC-017).
fn cue_payload(intent: fm_ui_egui::CueIntent) -> CommandPayload {
    match intent {
        fm_ui_egui::CueIntent::Set { list, spec } => CommandPayload::SetCueList {
            list,
            spec: Box::new(spec),
            position: None,
        },
        fm_ui_egui::CueIntent::Remove { list } => CommandPayload::RemoveCueList { list },
        fm_ui_egui::CueIntent::Control { list, operation } => {
            CommandPayload::CueControl { list, operation }
        }
    }
}

/// The protocol command for one Scripts window action (RC-011).
fn script_payload(intent: fm_ui_egui::ScriptIntent) -> CommandPayload {
    match intent {
        fm_ui_egui::ScriptIntent::Set {
            script,
            name,
            source,
        } => CommandPayload::SetScript {
            script,
            spec: Box::new(fm_protocol::ScriptSpec { name, source }),
            position: None,
        },
        fm_ui_egui::ScriptIntent::Remove { script } => CommandPayload::RemoveScript { script },
        fm_ui_egui::ScriptIntent::Run { script } => CommandPayload::RunScript { script },
        fm_ui_egui::ScriptIntent::Stop { runs } => CommandPayload::StopScript { runs },
    }
}

/// The protocol command for one Shortcuts window action or user shortcut
/// fire (RC-004).
/// The input an OSC message numbers (RC-004): the `number`th input of the
/// bank, 1-based, as `/freemix/switcher/preview/<n>` numbers them.
fn osc_input(state: &StudioUiState, number: core::num::NonZeroU32) -> Option<fm_types::InputId> {
    let index = usize::try_from(number.get() - 1).ok()?;
    state.view.as_ref()?.inputs.get(index).copied()
}

fn shortcut_payload(intent: fm_ui_egui::ShortcutIntent) -> CommandPayload {
    match intent {
        fm_ui_egui::ShortcutIntent::Set { shortcut, spec } => CommandPayload::SetShortcut {
            shortcut,
            spec,
            position: None,
        },
        fm_ui_egui::ShortcutIntent::Remove { shortcut } => {
            CommandPayload::RemoveShortcut { shortcut }
        }
        fm_ui_egui::ShortcutIntent::Fire {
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

fn playlist_payload(intent: PlaylistIntent) -> CommandPayload {
    let operation = match intent {
        PlaylistIntent::Set { loop_mode, entries } => {
            return CommandPayload::SetPlaylist { loop_mode, entries };
        }
        PlaylistIntent::Start { from } => PlaylistOperation::Start {
            at: PlaylistStart::Now,
            from,
        },
        PlaylistIntent::StartAfter { from, after_frames } => PlaylistOperation::Start {
            at: PlaylistStart::AfterFrames(after_frames),
            from,
        },
        PlaylistIntent::Stop => PlaylistOperation::Stop,
        PlaylistIntent::Pause => PlaylistOperation::Pause,
        PlaylistIntent::Resume => PlaylistOperation::Resume,
        PlaylistIntent::Next => PlaylistOperation::Next,
        PlaylistIntent::Previous => PlaylistOperation::Previous,
        PlaylistIntent::Jump { entry } => PlaylistOperation::Jump { entry },
    };
    CommandPayload::PlaylistControl { operation }
}

/// The live input add or remove a command payload carries, if any.
fn catalogue_request(payload: &CommandPayload) -> Option<CatalogueRequest> {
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
fn catalogue_refusal(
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
fn display_output_answer(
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
fn command_refusal(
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

fn grade_refusal(client: &Client, command_id: &str) -> Option<GradeRefusal> {
    let command = GradeCommand::from_payload(&client.command(command_id)?.command.payload)?;
    Some(GradeRefusal {
        command_id: command_id.to_owned(),
        target: command.target(),
    })
}

/// Unresolved live input adds and removes, in send order. Like the recorder
/// flags, a request clears exactly when its command resolves.
fn catalogue_pending_requests(client: &Client) -> Vec<CatalogueRequest> {
    client
        .model()
        .pending_commands()
        .iter()
        .filter_map(|command| client.command(command.id.as_str()))
        .filter_map(|record| catalogue_request(&record.command.payload))
        .collect()
}

const fn lifecycle_status(lifecycle: LifecycleState) -> StudioConnectionStatus {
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
const fn lifecycle_reconnect(lifecycle: LifecycleState) -> Option<ReconnectStatus> {
    match lifecycle {
        LifecycleState::Backoff(backoff) => Some(ReconnectStatus {
            attempt: backoff.attempt,
            delay_ms: backoff.delay_ms,
        }),
        _ => None,
    }
}

#[allow(clippy::too_many_lines)]
fn project_switch_refusal(error: &fm_protocol::ErrorMessage) -> String {
    format!("{}: {}", error.error.code, error.error.message)
}

#[allow(clippy::too_many_lines)] // one state publication mapping over every runtime value
fn runtime_state(runtime: &mut StudioRuntime, error: Option<String>) -> StudioUiState {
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
fn recording_desired_slots(view: &ClientView) -> [bool; 2] {
    std::array::from_fn(|index| {
        view.recording_desired(
            WireRecorderSlot::new(u8::try_from(index + 1).expect("two recorder slots fit in u8"))
                .expect("recorder slots are 1 or 2"),
        )
    })
}

/// Per-slot pending flags for unresolved `record_start`/`record_stop`
/// commands. The replicated model keeps an accepted command pending until its
/// durable revision is applied and removes a rejected one at its result, so a
/// slot's flag clears exactly when that slot's command resolves.
fn recording_command_pending(client: &Client) -> [bool; 2] {
    let mut pending = [false; 2];
    for command in client.model().pending_commands() {
        let Some(record) = client.command(command.id.as_str()) else {
            continue;
        };
        let recorder = match &record.command.payload {
            CommandPayload::RecordStart { recorder } | CommandPayload::RecordStop { recorder } => {
                *recorder
            }
            _ => continue,
        };
        let slot = usize::from(recorder.get()) - 1;
        if let Some(flag) = pending.get_mut(slot) {
            *flag = true;
        }
    }
    pending
}

/// Stream targets with an unresolved `stream_start`/`stream_stop` command, in
/// first-pending order without duplicates. Like the recorder flags, a target
/// clears exactly when its command resolves.
fn stream_command_pending_targets(client: &Client) -> Vec<WireStreamTargetId> {
    let mut pending = Vec::new();
    for command in client.model().pending_commands() {
        let Some(record) = client.command(command.id.as_str()) else {
            continue;
        };
        let target = match &record.command.payload {
            CommandPayload::StreamStart { target }
            | CommandPayload::StreamStop { target }
            | CommandPayload::StreamRetry { target }
            | CommandPayload::SetStreamTarget { target, .. }
            | CommandPayload::RemoveStreamTarget { target } => *target,
            _ => continue,
        };
        if !pending.contains(&target) {
            pending.push(target);
        }
    }
    pending
}

/// Whether a Start all or Stop all command is still unresolved.
fn stream_group_command_pending(client: &Client) -> bool {
    client.model().pending_commands().iter().any(|command| {
        client.command(command.id.as_str()).is_some_and(|record| {
            matches!(
                record.command.payload,
                CommandPayload::StreamStartAll | CommandPayload::StreamStopAll
            )
        })
    })
}

fn switcher_permissions(permissions: Option<&[String]>) -> (bool, bool) {
    (
        permissions.is_some_and(|values| values.iter().any(|value| value == "select_preview")),
        permissions.is_some_and(|values| values.iter().any(|value| value == "transition")),
    )
}

fn publish_runtime(
    runtime: &mut StudioRuntime,
    publisher: &StatePublisher,
    error: Option<String>,
) -> bool {
    publisher.publish(runtime_state(runtime, error))
}

fn publish_runtime_with_uncertainties(
    runtime: &mut StudioRuntime,
    publisher: &StatePublisher,
    error: Option<String>,
    terminal_uncertainties: &[TerminalUncertaintyNotice],
) -> bool {
    let mut state = runtime_state(runtime, error);
    state.terminal_uncertainties = terminal_uncertainties.to_vec();
    publisher.publish(state)
}

fn publish_deferred_runtime(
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

fn publish_recovery_runtime(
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

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream, UdpSocket},
        sync::{atomic::AtomicUsize, mpsc::sync_channel},
        thread::sleep,
    };

    use core::num::NonZeroU128;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::{fs, path::PathBuf, process::Command};

    use fm_protocol::{
        CURRENT_PROTOCOL_VERSION, CapabilityReportSummary, EngineIdentity, EventCursor,
        EventMessage, EventPayload, FadeToBlackPosition, FadeToBlackState, HandshakeOutcome,
        HandshakeResponse, HeartbeatAcknowledgementMessage, InputAudioStripStatus, InputStatus,
        ManualTransitionPosition, ManualTransitionStatus, OutputStatus, OverlayBorderPreset,
        OverlayPositionPreset, OverlayStatus, OverlayTransitionKind, Role, RuntimeEventMessage,
        RuntimeLifecycleEvent, ServerIdentity, SnapshotMessage, SnapshotReason,
        StreamRealizedState, StreamStatusMessage, StreamStatusSample, WireMessage, WireOutputId,
        WireStingerSlotId, WireStreamTargetId, decode_line, encode_line,
    };
    use fm_types::ProjectId;
    use fm_ui_model::{ClientModel, DurableChange, DurableProjectEvent, ProjectSnapshot};

    #[cfg(unix)]
    use crate::SupervisedConfig;
    use crate::{ConnectionConfig, ExistingConfig, RestartPolicy};

    use super::*;

    /// Failure bound for test-side waits; it must comfortably exceed
    /// `PEER_WAIT_TIMEOUT` so a slow but successful worker wait is not
    /// misreported by the test's own deadline.
    const HEARTBEAT_TEST_TIMEOUT: Duration = Duration::from_secs(10);

    struct HeartbeatPeer {
        reader: BufReader<TcpStream>,
        writer: TcpStream,
    }

    impl HeartbeatPeer {
        fn accept(listener: &TcpListener) -> Self {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(HEARTBEAT_TEST_TIMEOUT))
                .unwrap();
            Self {
                reader: BufReader::new(stream.try_clone().unwrap()),
                writer: stream,
            }
        }

        fn receive(&mut self) -> WireMessage {
            let mut line = String::new();
            assert_ne!(self.reader.read_line(&mut line).unwrap(), 0);
            decode_line(&line).unwrap()
        }

        fn handshake_request(&mut self) -> fm_protocol::HandshakeRequest {
            let WireMessage::HandshakeRequest(request) = self.receive() else {
                panic!("expected handshake request");
            };
            request
        }

        fn send(&mut self, message: &WireMessage) {
            self.writer
                .write_all(encode_line(message).unwrap().as_bytes())
                .unwrap();
        }

        /// Reads the next line, or `None` once the worker closed the session.
        /// A worker that shuts down with an unread heartbeat answer in its
        /// receive buffer resets the connection instead of a clean EOF, so
        /// a reset ends the scripted peer just like EOF.
        fn next_line(&mut self) -> Option<String> {
            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) => None,
                Ok(_) => Some(line),
                Err(error) if peer_closed(&error) => None,
                Err(error) => panic!("peer read failed: {error}"),
            }
        }

        /// Sends a record that may race the worker's shutdown; returns
        /// `false` once the worker closed the session.
        fn send_unless_closed(&mut self, message: &WireMessage) -> bool {
            match self
                .writer
                .write_all(encode_line(message).unwrap().as_bytes())
            {
                Ok(()) => true,
                Err(error) if peer_closed(&error) => false,
                Err(error) => panic!("peer write failed: {error}"),
            }
        }

        fn acknowledge_heartbeats_until_eof(&mut self) {
            loop {
                let Some(line) = self.next_line() else {
                    return;
                };
                let WireMessage::Heartbeat(heartbeat) = decode_line(&line).unwrap() else {
                    panic!("expected heartbeat");
                };
                if !self.send_unless_closed(&WireMessage::AudioMeters(AudioMetersMessage {
                    aux: Vec::new(),
                    server: heartbeat.server.clone(),
                    sequence: heartbeat.sequence,
                    frame: 1,
                    start_sample: 0,
                    end_sample: 1,
                    master: vec![AudioMeterChannel {
                        peak_millionths: 500_000,
                        rms_millionths: 250_000,
                    }],
                    inputs: Vec::new(),
                    monitor: None,
                    dynamics: Vec::new(),
                    loudness: Vec::new(),
                })) {
                    return;
                }
                if !self.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                    HeartbeatAcknowledgementMessage {
                        server: heartbeat.server,
                        heartbeat_sequence: heartbeat.sequence,
                        received_at_ms: heartbeat.sent_at_ms,
                    },
                )) {
                    return;
                }
            }
        }

        /// Answers every heartbeat with one stream-status record ahead of its
        /// acknowledgement, so the worker's acknowledgement wait must swallow
        /// the lossy record before matching the pending heartbeat.
        fn acknowledge_heartbeats_with_stream_status_until_eof(&mut self) {
            let mut sequence = 0;
            loop {
                let Some(line) = self.next_line() else {
                    return;
                };
                let WireMessage::Heartbeat(heartbeat) = decode_line(&line).unwrap() else {
                    panic!("expected heartbeat");
                };
                sequence += 1;
                if !self
                    .send_unless_closed(&WireMessage::StreamStatus(stream_status_message(sequence)))
                {
                    return;
                }
                if !self.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                    HeartbeatAcknowledgementMessage {
                        server: heartbeat.server,
                        heartbeat_sequence: heartbeat.sequence,
                        received_at_ms: heartbeat.sent_at_ms,
                    },
                )) {
                    return;
                }
            }
        }

        /// Answers every heartbeat with one complete multi-part Program
        /// monitor frame ahead of its acknowledgement.
        fn acknowledge_heartbeats_with_monitor_frames_until_eof(&mut self) {
            let mut sequence = 0;
            loop {
                let Some(line) = self.next_line() else {
                    return;
                };
                let WireMessage::Heartbeat(heartbeat) = decode_line(&line).unwrap() else {
                    panic!("expected heartbeat");
                };
                sequence += 1;
                for record in monitor_frame_records(MonitorTap::Program, sequence) {
                    if !self.send_unless_closed(&record) {
                        return;
                    }
                }
                if !self.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                    HeartbeatAcknowledgementMessage {
                        server: heartbeat.server,
                        heartbeat_sequence: heartbeat.sequence,
                        received_at_ms: heartbeat.sent_at_ms,
                    },
                )) {
                    return;
                }
            }
        }
    }

    fn peer_closed(error: &std::io::Error) -> bool {
        matches!(
            error.kind(),
            std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
        )
    }

    fn heartbeat_handshake(outcome: HandshakeOutcome) -> HandshakeResponse {
        HandshakeResponse {
            protocol: CURRENT_PROTOCOL_VERSION,
            granted_role: Role::Operator,
            permissions: Vec::new(),
            capabilities: CapabilityReportSummary {
                digest: String::new(),
                total: 0,
                available: 0,
                degraded: 0,
                unavailable: 0,
            },
            server: ServerIdentity {
                engine_id: "e".into(),
                project_id: "1".into(),
                state_epoch: 1,
                log_id: "l".into(),
            },
            current_revision: 4,
            outcome,
        }
    }

    fn heartbeat_snapshot() -> SnapshotMessage {
        let input = WireInputId::new(NonZeroU128::new(2).unwrap());
        SnapshotMessage {
            production_clocks: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: fm_protocol::FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: Vec::new(),
            frozen_inputs: Vec::new(),
            display_outputs: Vec::new(),
            display_output_states: Vec::new(),
            network_streams: Vec::new(),
            system_audio_inputs: Vec::new(),
            screen_capture_inputs: Vec::new(),
            capture_inputs: Vec::new(),
            engine: EngineIdentity {
                engine_id: "e".into(),
                state_epoch: 1,
                log_id: "l".into(),
            },
            revision: 4,
            show_name: String::new(),
            inputs: vec![InputStatus {
                input,
                name: "i".into(),
                lifecycle: fm_protocol::InputLifecycleStatus::default(),
            }],
            outputs: Vec::new(),
            input_audio_strips: vec![InputAudioStripStatus {
                pan_basis_points: 0,
                group: None,
                input,
                gain_millidb: 0,
                balance_basis_points: 0,
                muted: false,
                soloed: false,
                follow_video: false,
                delay_samples: 0,
                sends: fm_types::audio_bus::AudioSends::MASTER,
            }],
            desired_program: input,
            desired_preview: input,
            realized_program: input,
            realized_preview: input,
            desired_manual_transition: ManualTransitionStatus::Inactive,
            realized_manual_transition: ManualTransitionStatus::Inactive,
            desired_fade_to_black: FadeToBlackState {
                target_active: false,
                position: FadeToBlackPosition::LIVE,
            },
            realized_fade_to_black: FadeToBlackState {
                target_active: false,
                position: FadeToBlackPosition::LIVE,
            },
            stingers: Vec::new(),
            streams: vec![fm_protocol::StreamStatus {
                target: WireStreamTargetId::new(NonZeroU128::new(40).unwrap()),
                name: "rtmp-primary".into(),
                desired_running: true,
                realized: StreamRealizedState::Starting,
                detail: None,
            }],
            recordings: recording_roster([false, false]),
            desired_overlays: OverlayStatus::empty_channels(),
            realized_overlays: OverlayStatus::empty_channels(),
            edit_locks: fm_protocol::EditLockStatus::default(),
            edit_history: fm_protocol::EditHistoryStatus::EMPTY,
            titles: Vec::new(),
            scenes: Vec::new(),
            layout_scenes: Vec::new(),
            frame_rate: fm_types::FrameRate::new(30, 1).unwrap(),
            playlist_follows: false,
            grade_states: 0,
            animation_preset_states: 0,
            media_states: 0,
            paged_states: 0,
            cue_list_states: 0,
            script_states: 0,
            shortcut_states: 0,
            still_states: 0,
            media_list_states: 0,
            input_categories: Vec::new(),
            transition_favorites: fm_protocol::TransitionFavoriteStatus::defaults(),
            stream_targets: Vec::new(),
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
            transitions_in_flight: Vec::new(),
        }
    }

    /// The fixed two-slot recorder roster for test snapshots, in slot order.
    fn recording_roster(desired: [bool; 2]) -> Vec<fm_protocol::RecordingStatus> {
        desired
            .into_iter()
            .enumerate()
            .map(|(index, desired_active)| fm_protocol::RecordingStatus {
                recorder: wire_recorder(
                    u8::try_from(index + 1).expect("two recorder slots fit in u8"),
                ),
                desired_active,
            })
            .collect()
    }

    /// The wire recorder slot for `number`, which tests only call with 1 or 2.
    fn wire_recorder(number: u8) -> WireRecorderSlot {
        WireRecorderSlot::new(number).expect("test recorder slots are 1 or 2")
    }

    fn stream_status_message(sequence: u64) -> StreamStatusMessage {
        StreamStatusMessage {
            server: ServerIdentity {
                engine_id: "e".into(),
                project_id: "1".into(),
                state_epoch: 1,
                log_id: "l".into(),
            },
            sequence,
            samples: vec![StreamStatusSample {
                target: WireStreamTargetId::new(NonZeroU128::new(40).unwrap()),
                realized: StreamRealizedState::Live,
                connected: true,
                muxed_bytes: 2048,
                enqueued_pairs: 12,
                dropped_pairs: 3,
                failure: None,
                local: None,
                bitrate_kbps: 0,
                reconnects: 0,
                uptime_ms: 0,
            }],
        }
    }

    /// The lossy replay status (OR-012) a daemon pushes to every native
    /// Studio peer; `sequence` identifies which push the UI hydrated.
    fn replay_status_message(sequence: u64) -> fm_protocol::ReplayStatusMessage {
        fm_protocol::ReplayStatusMessage {
            server: ServerIdentity {
                engine_id: "e".into(),
                project_id: "1".into(),
                state_epoch: 1,
                log_id: "l".into(),
            },
            sequence,
            request_id: None,
            feed: fm_protocol::ReplayFeed::Synthetic,
            settings: fm_protocol::ReplaySettings::default(),
            root: "/tmp/freemix-replay".into(),
            live_frame: Some(0),
            mark_in: None,
            mark_out: None,
            recorded: Vec::new(),
            events: Vec::new(),
            lists: Vec::new(),
            players: Vec::new(),
            storage: None,
        }
    }

    fn command_event(revision: u64) -> EventMessage {
        let snapshot = heartbeat_snapshot();
        let input = snapshot.inputs[0].input;
        EventMessage {
            edit_history: fm_protocol::EditHistoryStatus::EMPTY,
            cursor: EventCursor {
                engine: EngineIdentity {
                    engine_id: "e".into(),
                    state_epoch: 1,
                    log_id: "l".into(),
                },
                revision,
            },
            payload: EventPayload::DesiredSwitcher {
                program: input,
                preview: input,
                manual_transition: ManualTransitionStatus::Inactive,
                fade_to_black: FadeToBlackState {
                    target_active: false,
                    position: FadeToBlackPosition::LIVE,
                },
                overlays: OverlayStatus::empty_channels(),
                input_audio_strips: snapshot.input_audio_strips,
            },
        }
    }

    fn command_runtime_event(revision: u64) -> RuntimeEventMessage {
        RuntimeEventMessage {
            server: ServerIdentity {
                engine_id: "e".into(),
                project_id: "1".into(),
                state_epoch: 1,
                log_id: "l".into(),
            },
            revision,
            generation: 1,
            sequence: 1,
            event: RuntimeLifecycleEvent::Realized {
                domain: "switcher".to_owned(),
                manual_transition: ManualTransitionStatus::Inactive,
                fade_to_black: FadeToBlackState {
                    target_active: false,
                    position: FadeToBlackPosition::LIVE,
                },
            },
        }
    }

    fn recording_event(revision: u64, recorder: u8, active: bool) -> EventMessage {
        EventMessage {
            edit_history: fm_protocol::EditHistoryStatus::EMPTY,
            cursor: EventCursor {
                engine: EngineIdentity {
                    engine_id: "e".into(),
                    state_epoch: 1,
                    log_id: "l".into(),
                },
                revision,
            },
            payload: EventPayload::RecordingChanged {
                recorder: wire_recorder(recorder),
                active,
            },
        }
    }

    fn recording_runtime_event(revision: u64, sequence: u64) -> RuntimeEventMessage {
        RuntimeEventMessage {
            sequence,
            ..command_runtime_event(revision)
        }
    }

    #[cfg(unix)]
    #[allow(clippy::needless_pass_by_value)] // ownership moves into the spawned server thread
    fn serve_worker_recovery(listener: TcpListener) {
        let mut first = HeartbeatPeer::accept(&listener);
        first.handshake_request();
        first.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
            HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            },
        )));
        first.send(&WireMessage::Snapshot(heartbeat_snapshot()));
        first.acknowledge_heartbeats_until_eof();

        let mut resume = HeartbeatPeer::accept(&listener);
        let cursor = resume
            .handshake_request()
            .resume_cursor
            .expect("resume cursor");
        resume.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
            HandshakeOutcome::Resume { cursor },
        )));
        resume.acknowledge_heartbeats_until_eof();

        let mut snapshot = HeartbeatPeer::accept(&listener);
        assert_eq!(snapshot.handshake_request().resume_cursor, None);
        snapshot.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
            HandshakeOutcome::Snapshot {
                reason: SnapshotReason::HistoryUnavailable,
            },
        )));
        snapshot.send(&WireMessage::Snapshot(heartbeat_snapshot()));
        snapshot.acknowledge_heartbeats_until_eof();
    }

    #[cfg(unix)]
    struct TestDirectory(PathBuf);

    #[cfg(unix)]
    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "freemix-studio-idle-exit-{}-{}",
                std::process::id(),
                worker_nonce()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    #[cfg(unix)]
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    fn idle_exit_helper(directory: &TestDirectory, address: std::net::SocketAddr) -> PathBuf {
        let path = directory.path("freemixd-test-helper");
        // Stage the text in a never-executed file and let a `cp` child create
        // the executable inode, so no write descriptor to it can leak into a
        // concurrent test thread's fork and make our exec fail with ETXTBSY.
        let staged = directory.path("freemixd-test-helper.source");
        fs::write(
            &staged,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"$2.pid\"\nprintf '%s\\n' \"$$\" >> \"$2.launches\"\nprintf 'FREEMIXD_READY\\tv=1\\taddress={address}\\tproject_id=1\\n'\nIFS= read -r hold\n"
            ),
        )
        .unwrap();
        let status = std::process::Command::new("/bin/cp")
            .arg(&staged)
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success(), "failed to install test helper script");
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        path
    }

    fn receive_connection_state(updates: &StateUpdates, expected: StudioConnectionStatus) {
        receive_state_where(updates, |state| state.connection_status == expected);
    }

    #[cfg(unix)]
    fn receive_meter_state(updates: &StateUpdates) {
        let state = receive_state_where(updates, |state| state.audio_meters.is_some());
        assert_eq!(state.connection_status, StudioConnectionStatus::Ready);
    }

    /// Mirrors [`receive_meter_state`] for the lossy stream-status roster:
    /// returns the first publication that hydrated a latest status sample.
    fn receive_stream_status_state(updates: &StateUpdates) -> StudioUiState {
        loop {
            let state = receive_next_state(updates);
            if state.stream_status.is_some() {
                assert_eq!(state.connection_status, StudioConnectionStatus::Ready);
                assert!(
                    state.error.is_none(),
                    "stream status publication carried an error: {:?}",
                    state.error
                );
                return state;
            }
        }
    }

    #[test]
    fn state_mailbox_keeps_latest_state_when_notification_is_full() {
        let (publisher, updates) = state_mailbox(egui::Context::default());
        assert!(publisher.publish(StudioUiState::new(StudioConnectionStatus::Launching)));
        assert!(publisher.publish(StudioUiState::new(StudioConnectionStatus::Ready)));
        assert_eq!(
            updates.try_recv().unwrap().connection_status,
            StudioConnectionStatus::Ready
        );
        drop(updates);
        assert!(!publisher.publish(StudioUiState::new(StudioConnectionStatus::Failed)));
    }

    #[test]
    fn one_shot_refusals_survive_a_later_publication_before_the_ui_reads() {
        // A refused input removal is published in exactly one state; the
        // next meter or monitor publication used to replace it before the
        // UI's frame took it, so the request vanished without its refusal.
        let (publisher, updates) = state_mailbox(egui::Context::default());
        let refusal = CatalogueRefusal {
            command_id: "remove-1".to_owned(),
            request: CatalogueRequest::Remove {
                input: WireInputId::new(NonZeroU128::new(1).unwrap()).to_domain(),
            },
            code: "conflict".to_owned(),
            reason: Some("input_in_use".to_owned()),
            message: "input 1 cannot be removed: it is on Program".to_owned(),
            typed_reason: None,
        };
        let grade = GradeRefusal {
            command_id: "grade-1".to_owned(),
            target: None,
        };
        let mut refused = StudioUiState::new(StudioConnectionStatus::Ready);
        refused.catalogue_refusal = Some(refusal.clone());
        refused.grade_refusal = Some(grade.clone());
        let notice = CommandRefusalNotice {
            command_id: "remove-1".to_owned(),
            code: "conflict".to_owned(),
            message: "input 1 cannot be removed: it is on Program".to_owned(),
            reason: Some(fm_protocol::RefusalReason::InputInUse {
                input: 1,
                usage: fm_protocol::InputUse::Program,
            }),
            issue: None,
            error: "Command rejected (conflict): input 1 is on Program".to_owned(),
            script_run: None,
        };
        refused.command_refusals = vec![notice.clone()];
        refused.error = Some("Command rejected (conflict): input 1 is on Program".to_owned());
        assert!(publisher.publish(refused));
        // A meter update lands before the frame reads the mailbox.
        assert!(publisher.publish(StudioUiState::new(StudioConnectionStatus::Ready)));
        let seen = updates.try_recv().unwrap();
        assert_eq!(seen.catalogue_refusal, Some(refusal));
        assert_eq!(seen.grade_refusal, Some(grade));
        assert_eq!(seen.command_refusals, [notice]);
        assert_eq!(
            seen.error.as_deref(),
            Some("Command rejected (conflict): input 1 is on Program")
        );
        // Delivered once: the next state no longer carries them.
        assert!(publisher.publish(StudioUiState::new(StudioConnectionStatus::Ready)));
        let next = updates.try_recv().unwrap();
        assert_eq!(next.catalogue_refusal, None);
        assert_eq!(next.grade_refusal, None);
        assert_eq!(next.command_refusals, []);
        assert_eq!(next.error, None);
        // A connection change does not carry an older error into the new
        // connection state.
        let mut lost = StudioUiState::new(StudioConnectionStatus::Backoff);
        lost.error = Some("The daemon closed the connection".to_owned());
        assert!(publisher.publish(lost));
        assert!(publisher.publish(StudioUiState::new(StudioConnectionStatus::Ready)));
        assert_eq!(updates.try_recv().unwrap().error, None);
    }

    #[test]
    fn two_refusals_before_one_frame_both_reach_the_ui_in_order() {
        // Two commands are refused before the UI's next frame: the second
        // publication used to replace the first refusal, or (when it carried
        // no refusal) keep the first refusal's wording over the second
        // error.
        let (publisher, updates) = state_mailbox(egui::Context::default());
        let rejected = |id: &str, reason: Option<fm_protocol::RefusalReason>| {
            CommandRefusalNotice::from_result(&CommandResult::Rejected {
                id: id.to_owned(),
                code: "conflict".to_owned(),
                message: format!("{id} refused"),
                fields: Vec::new(),
                current_revision: 3,
                retryable: false,
                reason,
            })
            .unwrap()
        };
        let first = rejected("c-1", Some(fm_protocol::RefusalReason::ProjectLocked));
        let second = rejected("c-2", None);
        for notice in [&first, &second] {
            let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
            state.error = Some(notice.error.clone());
            state.command_refusals = vec![notice.clone()];
            assert!(publisher.publish(state));
        }
        // A meter update lands too.
        assert!(publisher.publish(StudioUiState::new(StudioConnectionStatus::Ready)));
        let seen = updates.try_recv().unwrap();
        assert_eq!(seen.command_refusals, [first, second.clone()]);
        assert_eq!(seen.error.as_deref(), Some(second.error.as_str()));

        // A flood keeps its newest refusals, bounded.
        for index in 0..(MAX_QUEUED_REFUSALS + 5) {
            let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
            state.command_refusals = vec![rejected(&format!("f-{index}"), None)];
            assert!(publisher.publish(state));
        }
        let flood = updates.try_recv().unwrap().command_refusals;
        assert_eq!(flood.len(), MAX_QUEUED_REFUSALS);
        assert_eq!(flood[0].command_id, "f-5");
    }

    #[test]
    fn finished_worker_keeps_its_last_published_failure() {
        // The worker publishes its startup failure and exits between the
        // frame's mailbox read and the finish check: the specific error must
        // survive instead of becoming "stopped unexpectedly".
        let (publisher, updates) = state_mailbox(egui::Context::default());
        let mut failed = StudioUiState::new(StudioConnectionStatus::Failed);
        failed.error = Some("Studio startup failed: freemixd not found".to_owned());
        assert!(publisher.publish(failed.clone()));
        let mut state = StudioUiState::new(StudioConnectionStatus::Launching);
        let mut updates = Some(updates);
        reconcile_finished_worker(&mut state, &mut updates, false);
        assert!(updates.is_none());
        assert_eq!(state, failed);

        // Without a final publication the exit is still reported.
        let (_publisher, updates) = state_mailbox(egui::Context::default());
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
        reconcile_finished_worker(&mut state, &mut Some(updates), false);
        assert_eq!(state.connection_status, StudioConnectionStatus::Failed);
        assert_eq!(
            state.error.as_deref(),
            Some("Studio worker stopped unexpectedly")
        );
        let mut state = failed.clone();
        reconcile_finished_worker(&mut state, &mut None, true);
        assert_eq!(state.error.as_deref(), Some("Studio worker panicked"));
    }

    #[test]
    fn backoff_lifecycle_exposes_reconnect_attempt_to_the_ui() {
        let backoff = LifecycleState::Backoff(fm_client::ReconnectBackoff {
            attempt: 4,
            delay_ms: 1_600,
        });
        assert_eq!(lifecycle_status(backoff), StudioConnectionStatus::Backoff);
        assert_eq!(
            lifecycle_reconnect(backoff),
            Some(ReconnectStatus {
                attempt: 4,
                delay_ms: 1_600,
            })
        );
        assert_eq!(lifecycle_reconnect(LifecycleState::Ready), None);
        assert_eq!(lifecycle_reconnect(LifecycleState::Connecting), None);
    }

    #[test]
    fn worker_panic_is_reported_without_blocking_live_ui() {
        let worker = thread::spawn(|| panic!("test worker panic"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while !worker.is_finished() {
            assert!(std::time::Instant::now() < deadline);
            thread::yield_now();
        }
        let mut app = StudioApp {
            shell: StudioShell::default(),
            state: StudioUiState::new(StudioConnectionStatus::Ready),
            requests: None,
            pending_intents: PendingIntents::new(),
            updates: None,
            worker: Some(worker),
            shutdown_sent: false,
            osc: None,
            midi: None,
            hid: None,
            midi_output: crate::midi::MidiOutput::start(),
            sent_midi_feedback: Vec::new(),
            omt: crate::omt::OmtDiscovery::disabled(),
            sent_omt_sources: Vec::new(),
            osc_rejected: 0,
            osc_notice: None,
            preferences: PreferenceStore::new(
                None,
                SavedPreferences::default(),
                fm_ui_model::i18n::Locale::ENGLISH,
                fm_ui_egui::ConsoleLayout::default(),
                fm_ui_egui::Appearance::default(),
            ),
            preferences_notice: None,
            screens_checked: None,
            project_bundle: None,
        };

        app.check_worker_health();

        assert!(app.worker.is_none());
        assert_eq!(app.state.connection_status, StudioConnectionStatus::Failed);
        assert_eq!(app.state.error.as_deref(), Some("Studio worker panicked"));
    }

    #[test]
    fn frozen_still_request_round_trips_through_the_session() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            let request = loop {
                match peer.receive() {
                    WireMessage::FrozenStillRequest(request) => break request,
                    WireMessage::Heartbeat(heartbeat) => {
                        peer.send(&WireMessage::HeartbeatAcknowledgement(
                            HeartbeatAcknowledgementMessage {
                                server: heartbeat.server,
                                heartbeat_sequence: heartbeat.sequence,
                                received_at_ms: heartbeat.sent_at_ms,
                            },
                        ));
                    }
                    other => panic!("expected the frozen-still request, got {other:?}"),
                }
            };
            assert_eq!(request.protocol, CURRENT_PROTOCOL_VERSION);
            assert!(request.request_id.starts_with("studio-frozen-still-"));
            peer.send(&WireMessage::FrozenStillResponse(
                fm_protocol::FrozenStillResponse {
                    protocol: CURRENT_PROTOCOL_VERSION,
                    request_id: request.request_id,
                    input: request.input,
                    width: 1920,
                    height: 1080,
                    asset_uri: "asset://frozen-2.png".into(),
                    path: "assets/frozen-2.png".into(),
                },
            ));
            peer.acknowledge_heartbeats_until_eof();
        });
        let project = ProjectId::new(NonZeroU128::new(1).unwrap());
        let mut runtime = StudioRuntime::new(StudioConfig {
            connection: ConnectionConfig::Existing(ExistingConfig {
                address,
                expected_project_id: project,
            }),
            client_id: "frozen-still-test".to_owned(),
            desired_role: Role::Operator,
            restart_policy: RestartPolicy {
                maximum_restarts: 0,
            },
            osc_listen: None,
            transport: crate::ControlTransport::Tcp,
            ui: crate::UiPreferences::default(),
        })
        .unwrap();
        runtime.connect(HEARTBEAT_TEST_TIMEOUT).unwrap();
        let input = WireInputId::new(NonZeroU128::new(2).unwrap()).to_domain();
        assert!(runtime.request_frozen_still(input));
        let event = runtime
            .receive_timeout(HEARTBEAT_TEST_TIMEOUT)
            .unwrap()
            .expect("the still answer arrives");
        let SessionEvent::FrozenStillResponse { response } = event else {
            panic!("expected a frozen-still response, got {event:?}");
        };
        runtime.apply_frozen_still_response(&response);
        let capture = runtime.frozen_still().expect("the capture is retained");
        assert_eq!(capture.input, input);
        assert_eq!((capture.width, capture.height), (1920, 1080));
        assert_eq!(capture.asset_uri, "asset://frozen-2.png");
        assert_eq!(capture.path, "assets/frozen-2.png");
        drop(runtime);
        server.join().unwrap();
    }

    #[test]
    fn alias_effects_request_round_trips_through_the_session() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            let request = loop {
                match peer.receive() {
                    WireMessage::AliasEffectsRequest(request) => break request,
                    WireMessage::Heartbeat(heartbeat) => {
                        peer.send(&WireMessage::HeartbeatAcknowledgement(
                            HeartbeatAcknowledgementMessage {
                                server: heartbeat.server,
                                heartbeat_sequence: heartbeat.sequence,
                                received_at_ms: heartbeat.sent_at_ms,
                            },
                        ));
                    }
                    other => panic!("expected the alias-effects request, got {other:?}"),
                }
            };
            assert_eq!(request.protocol, CURRENT_PROTOCOL_VERSION);
            assert!(request.request_id.starts_with("studio-alias-effects-"));
            peer.send(&WireMessage::AliasEffectsResponse(
                fm_protocol::AliasEffectsResponse {
                    protocol: CURRENT_PROTOCOL_VERSION,
                    request_id: request.request_id,
                    input: request.input,
                    effects: vec![fm_protocol::WireLayerEffect {
                        name: "saturation".into(),
                        parameters: vec![-50],
                    }],
                },
            ));
            peer.acknowledge_heartbeats_until_eof();
        });
        let project = ProjectId::new(NonZeroU128::new(1).unwrap());
        let mut runtime = StudioRuntime::new(StudioConfig {
            connection: ConnectionConfig::Existing(ExistingConfig {
                address,
                expected_project_id: project,
            }),
            client_id: "alias-effects-test".to_owned(),
            desired_role: Role::Operator,
            restart_policy: RestartPolicy {
                maximum_restarts: 0,
            },
            osc_listen: None,
            transport: crate::ControlTransport::Tcp,
            ui: crate::UiPreferences::default(),
        })
        .unwrap();
        runtime.connect(HEARTBEAT_TEST_TIMEOUT).unwrap();
        let input = WireInputId::new(NonZeroU128::new(2).unwrap()).to_domain();
        assert!(runtime.request_alias_effects(input));
        let event = runtime
            .receive_timeout(HEARTBEAT_TEST_TIMEOUT)
            .unwrap()
            .expect("the alias-effects answer arrives");
        let SessionEvent::AliasEffectsResponse { response } = event else {
            panic!("expected an alias-effects response, got {event:?}");
        };
        runtime.apply_alias_effects_response(&response);
        let effects = runtime.alias_effects().get(&input).expect("read effects");
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].name, "saturation");
        assert_eq!(effects[0].parameters, vec![-50]);
        drop(runtime);
        server.join().unwrap();
    }

    #[test]
    fn recovery_publication_preserves_terminal_uncertainties_and_deferred_fifo() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            peer.acknowledge_heartbeats_until_eof();
        });
        let project = ProjectId::new(NonZeroU128::new(1).unwrap());
        let mut runtime = StudioRuntime::new(StudioConfig {
            connection: ConnectionConfig::Existing(ExistingConfig {
                address,
                expected_project_id: project,
            }),
            client_id: "terminal-uncertainty-publication-test".to_owned(),
            desired_role: Role::Operator,
            restart_policy: RestartPolicy {
                maximum_restarts: 0,
            },
            osc_listen: None,
            transport: crate::ControlTransport::Tcp,
            ui: crate::UiPreferences::default(),
        })
        .unwrap();
        runtime.connect(HEARTBEAT_TEST_TIMEOUT).unwrap();

        let first = TerminalUncertaintyNotice {
            command_id: "local-1".to_owned(),
            received_command_id: "server-1".to_owned(),
        };
        let second = TerminalUncertaintyNotice {
            command_id: "local-2".to_owned(),
            received_command_id: "server-2".to_owned(),
        };
        let mut recovery = WorkerRecovery::new(Some("reconnect pending".to_owned()), None);
        recovery.terminal_uncertainties = vec![first.clone(), second.clone()];
        recovery.deferred_intents.push_back(StudioIntent::Cut);
        let (publisher, updates) = state_mailbox(egui::Context::default());

        assert!(publish_recovery_runtime(
            &mut runtime,
            &publisher,
            &recovery
        ));
        updates
            .receiver
            .recv_timeout(HEARTBEAT_TEST_TIMEOUT)
            .unwrap();
        let state = updates.latest.lock().unwrap().take().unwrap();
        assert_eq!(state.terminal_uncertainties, vec![first, second]);
        assert_eq!(
            state.notice.as_deref(),
            Some("Queued 1 command(s) in operator FIFO")
        );
        assert_eq!(
            state.error.as_deref(),
            Some(
                "reconnect pending; Terminal command uncertainty remains after authoritative resync: \"local-1\" (server receipt \"server-1\"), \"local-2\" (server receipt \"server-2\")"
            )
        );
        drop(runtime);
        server.join().unwrap();
    }

    fn manual_position(basis_points: u16) -> StudioIntent {
        StudioIntent::SetManualTransitionPosition {
            position: ManualTransitionPosition::new(basis_points).unwrap(),
        }
    }

    #[test]
    fn pending_intents_coalesce_manual_positions_after_outer_queue_full() {
        let (sender, receiver) = sync_channel(1);
        sender
            .send(WorkerRequest::Intent(StudioIntent::Cut))
            .unwrap();
        let mut pending = PendingIntents::new();
        for position in [1_000, 2_000, 3_000] {
            assert_eq!(pending.submit(&sender, manual_position(position)), Ok(()));
        }

        assert_eq!(
            receiver.try_recv().unwrap(),
            WorkerRequest::Intent(StudioIntent::Cut)
        );
        assert_eq!(pending.flush(&sender), Ok(()));
        assert_eq!(
            receiver.try_recv().unwrap(),
            WorkerRequest::Intent(manual_position(3_000))
        );
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // values bounded by REQUEST_CAPACITY
    fn pending_intents_coalesce_adjacent_audio_updates_without_crossing_boundaries() {
        let input = WireInputId::new(NonZeroU128::new(2).unwrap()).to_domain();
        let other_input = WireInputId::new(NonZeroU128::new(3).unwrap()).to_domain();
        let mut pending = PendingIntents::new();
        let initial = StudioIntent::SetInputAudioStrip {
            input,
            update: InputAudioStripUpdate {
                muted: Some(false),
                soloed: Some(false),
                follow_video: Some(false),
                ..InputAudioStripUpdate::default()
            },
        };
        assert_eq!(pending.push(initial), Ok(()));
        for value in 1..=REQUEST_CAPACITY {
            assert_eq!(
                pending.push(StudioIntent::SetInputAudioStrip {
                    input,
                    update: InputAudioStripUpdate {
                        gain_millidb: Some(value as i32),
                        balance_basis_points: Some(-(value as i32)),
                        delay_samples: Some(0),
                        ..InputAudioStripUpdate::default()
                    },
                }),
                Ok(())
            );
        }
        let coalesced = StudioIntent::SetInputAudioStrip {
            input,
            update: InputAudioStripUpdate {
                gain_millidb: Some(REQUEST_CAPACITY as i32),
                balance_basis_points: Some(-(REQUEST_CAPACITY as i32)),
                pan_basis_points: None,
                muted: Some(false),
                soloed: Some(false),
                follow_video: Some(false),
                delay_samples: Some(0),
                sends: None,
            },
        };
        assert_eq!(pending.intents, VecDeque::from([coalesced.clone()]));

        let other = StudioIntent::SetInputAudioStrip {
            input: other_input,
            update: InputAudioStripUpdate {
                muted: Some(true),
                ..InputAudioStripUpdate::default()
            },
        };
        assert_eq!(pending.push(other.clone()), Ok(()));
        assert_eq!(pending.push(StudioIntent::Cut), Ok(()));
        assert_eq!(pending.push(other.clone()), Ok(()));
        assert_eq!(
            pending.intents,
            VecDeque::from([coalesced.clone(), other.clone(), StudioIntent::Cut, other])
        );
    }

    #[test]
    fn pending_intents_keep_manual_position_before_commit_after_retry() {
        let (sender, receiver) = sync_channel(1);
        sender
            .send(WorkerRequest::Intent(StudioIntent::Cut))
            .unwrap();
        let mut pending = PendingIntents::new();
        assert_eq!(pending.submit(&sender, manual_position(3_000)), Ok(()));
        assert_eq!(
            pending.submit(&sender, StudioIntent::CommitManualTransition),
            Ok(())
        );

        assert_eq!(
            receiver.try_recv().unwrap(),
            WorkerRequest::Intent(StudioIntent::Cut)
        );
        assert_eq!(pending.flush(&sender), Ok(()));
        assert_eq!(
            receiver.try_recv().unwrap(),
            WorkerRequest::Intent(manual_position(3_000))
        );
        assert_eq!(pending.flush(&sender), Ok(()));
        assert_eq!(
            receiver.try_recv().unwrap(),
            WorkerRequest::Intent(StudioIntent::CommitManualTransition)
        );
    }

    #[cfg(unix)]
    #[test]
    fn studio_worker_recovers_after_idle_supervised_daemon_exit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || serve_worker_recovery(listener));
        let directory = TestDirectory::new();
        let project_bundle = directory.path("show.freemix");
        let daemon_executable = idle_exit_helper(&directory, address);
        let (request_sender, request_receiver) = sync_channel(REQUEST_CAPACITY);
        let (publisher, updates) = state_mailbox(egui::Context::default());
        let worker = thread::spawn(move || {
            run_worker(
                StudioConfig {
                    connection: ConnectionConfig::Supervised(SupervisedConfig {
                        project_bundle,
                        daemon_executable,
                        listen: "127.0.0.1:0".parse().unwrap(),
                        web_listen: None,
                        web: crate::SupervisedWeb::default(),
                        live_lan_listen: None,
                    }),
                    client_id: "idle-exit-worker-test".to_owned(),
                    desired_role: Role::Operator,
                    restart_policy: RestartPolicy {
                        maximum_restarts: 1,
                    },
                    osc_listen: None,
                    transport: crate::ControlTransport::Tcp,
                    ui: crate::UiPreferences::default(),
                },
                &request_receiver,
                &publisher,
            );
        });

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        receive_meter_state(&updates);
        let pid_path = directory.path("show.freemix.pid");
        let pid = fs::read_to_string(pid_path).unwrap();
        assert!(
            Command::new("/bin/kill")
                .args(["-TERM", pid.trim()])
                .status()
                .unwrap()
                .success()
        );
        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        assert_eq!(
            fs::read_to_string(directory.path("show.freemix.launches"))
                .unwrap()
                .lines()
                .count(),
            2
        );

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    /// Spawns the real worker loop against a scripted TCP peer.
    fn spawn_existing_worker(
        address: std::net::SocketAddr,
        client_id: &'static str,
    ) -> (
        std::sync::mpsc::SyncSender<WorkerRequest>,
        StateUpdates,
        thread::JoinHandle<()>,
    ) {
        let (request_sender, request_receiver) = sync_channel(REQUEST_CAPACITY);
        let (publisher, updates) = state_mailbox(egui::Context::default());
        let worker = thread::spawn(move || {
            run_worker(
                StudioConfig {
                    connection: ConnectionConfig::Existing(ExistingConfig {
                        address,
                        expected_project_id: ProjectId::new(NonZeroU128::new(1).unwrap()),
                    }),
                    client_id: client_id.to_owned(),
                    desired_role: Role::Operator,
                    restart_policy: RestartPolicy {
                        maximum_restarts: 0,
                    },
                    osc_listen: None,
                    transport: crate::ControlTransport::Tcp,
                    ui: crate::UiPreferences::default(),
                },
                &request_receiver,
                &publisher,
            );
        });
        (request_sender, updates, worker)
    }

    #[test]
    fn project_recovery_status_sets_studio_recovery_notice() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            peer.send(&WireMessage::ProjectRecoveryStatus(
                fm_protocol::ProjectRecoveryStatusMessage {
                    server: ServerIdentity {
                        engine_id: "e".into(),
                        project_id: "1".into(),
                        state_epoch: 1,
                        log_id: "l".into(),
                    },
                    autosave_interval_seconds: 300,
                    autosave_generations: 2,
                    latest_autosave_generation: Some(2),
                    startup_recovered_generation: Some(1),
                    startup_recovered_revision: Some(4),
                    startup_rejected_generations: 1,
                },
            ));
            peer.acknowledge_heartbeats_until_eof();
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "project-recovery-idle-test");
        let state = receive_state_where(&updates, |state| {
            state.notice.as_deref().is_some_and(|notice| {
                notice.contains("autosave generation 1") && notice.contains("revision 4")
            })
        });
        assert_eq!(
            state.notice.as_deref(),
            Some(
                "Recovered the show from autosave generation 1 at revision 4; skipped 1 unusable newer generation(s)"
            )
        );
        assert_eq!(state.connection_status, StudioConnectionStatus::Ready);

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // three scripted operations in one worker
    fn studio_runs_on_demand_project_recovery_operations() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            let server_identity = ServerIdentity {
                engine_id: "e".into(),
                project_id: "1".into(),
                state_epoch: 1,
                log_id: "l".into(),
            };
            for (operation, generations) in [
                (fm_protocol::ProjectRecoveryOperation::Status, 1),
                (fm_protocol::ProjectRecoveryOperation::Autosave, 2),
                (fm_protocol::ProjectRecoveryOperation::Save, 2),
            ] {
                let request = loop {
                    let Some(line) = peer.next_line() else {
                        return;
                    };
                    match decode_line(&line).unwrap() {
                        WireMessage::ProjectRecoveryRequest(request) => break request,
                        WireMessage::Heartbeat(heartbeat) => {
                            peer.send(&WireMessage::HeartbeatAcknowledgement(
                                HeartbeatAcknowledgementMessage {
                                    server: heartbeat.server,
                                    heartbeat_sequence: heartbeat.sequence,
                                    received_at_ms: heartbeat.sent_at_ms,
                                },
                            ));
                        }
                        other => panic!("unexpected studio message {other:?}"),
                    }
                };
                assert_eq!(request.protocol, CURRENT_PROTOCOL_VERSION);
                assert!(request.request_id.starts_with("studio-project-recovery-"));
                assert_eq!(request.operation, operation);
                if operation == fm_protocol::ProjectRecoveryOperation::Save {
                    peer.send(&WireMessage::Error(fm_protocol::ErrorMessage {
                        request_id: Some(request.request_id),
                        current_revision: Some(4),
                        error: fm_protocol::StructuredError {
                            code: "save_failed".into(),
                            message: "save store unavailable".into(),
                            fields: Vec::new(),
                            retryable: false,
                        },
                    }));
                    continue;
                }
                let status = fm_protocol::ProjectRecoveryStatusMessage {
                    server: server_identity.clone(),
                    autosave_interval_seconds: 300,
                    autosave_generations: generations,
                    latest_autosave_generation: Some(u64::from(generations)),
                    startup_recovered_generation: None,
                    startup_recovered_revision: None,
                    startup_rejected_generations: 0,
                };
                peer.send(&WireMessage::ProjectRecoveryResponse(
                    fm_protocol::ProjectRecoveryResponse {
                        protocol: CURRENT_PROTOCOL_VERSION,
                        request_id: request.request_id,
                        status,
                        written_generation: (operation
                            == fm_protocol::ProjectRecoveryOperation::Autosave)
                            .then_some(u64::from(generations)),
                        saved_revision: None,
                    },
                ));
            }
            peer.acknowledge_heartbeats_until_eof();
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "project-recovery-on-demand-test");
        // Wait for the worker to be ready with the initial snapshot.
        let _ = receive_state_where(&updates, |state| {
            state.connection_status == StudioConnectionStatus::Ready
        });

        request_sender
            .send(WorkerRequest::Intent(
                StudioIntent::RequestProjectRecovery {
                    operation: fm_protocol::ProjectRecoveryOperation::Status,
                },
            ))
            .unwrap();
        let status = receive_state_where(&updates, |state| {
            !state.project_recovery_pending
                && state
                    .project_recovery
                    .as_ref()
                    .is_some_and(|status| status.autosave_generations == 1)
        });
        assert_eq!(status.project_recovery_error, None);
        assert_eq!(
            status
                .project_recovery
                .as_ref()
                .and_then(|status| status.latest_autosave_generation),
            Some(1)
        );

        request_sender
            .send(WorkerRequest::Intent(
                StudioIntent::RequestProjectRecovery {
                    operation: fm_protocol::ProjectRecoveryOperation::Autosave,
                },
            ))
            .unwrap();
        let autosaved = receive_state_where(&updates, |state| {
            !state.project_recovery_pending
                && state
                    .project_recovery
                    .as_ref()
                    .is_some_and(|status| status.autosave_generations == 2)
        });
        assert_eq!(autosaved.project_recovery_error, None);

        request_sender
            .send(WorkerRequest::Intent(
                StudioIntent::RequestProjectRecovery {
                    operation: fm_protocol::ProjectRecoveryOperation::Save,
                },
            ))
            .unwrap();
        let failed = receive_state_where(&updates, |state| {
            !state.project_recovery_pending && state.project_recovery_error.is_some()
        });
        assert_eq!(
            failed.project_recovery_error.as_deref(),
            Some("save store unavailable")
        );
        assert_eq!(
            failed
                .project_recovery
                .as_ref()
                .and_then(|status| status.latest_autosave_generation),
            Some(2)
        );

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // two scripted bundle answers in one worker
    fn studio_runs_remote_project_bundle_operations() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            for (expected, answer) in [
                (
                    fm_protocol::ProjectBundleOperation::Export {
                        source: "/tmp/source.freemix".into(),
                        destination: "/tmp/dest.freemix".into(),
                    },
                    Ok(fm_protocol::ProjectBundleOutcome::Exported {
                        project_id: "77".into(),
                        name: "Export Show".into(),
                        assets: 2,
                        bytes: 1234,
                    }),
                ),
                (
                    fm_protocol::ProjectBundleOperation::RecentList {
                        file: "/tmp/recent.json".into(),
                    },
                    Err(fm_protocol::StructuredError {
                        code: "bundle_failed".into(),
                        message: "recent file unreadable".into(),
                        fields: Vec::new(),
                        retryable: false,
                    }),
                ),
            ] {
                let request = loop {
                    let Some(line) = peer.next_line() else {
                        return;
                    };
                    match decode_line(&line).unwrap() {
                        WireMessage::ProjectBundleRequest(request) => break request,
                        WireMessage::Heartbeat(heartbeat) => {
                            peer.send(&WireMessage::HeartbeatAcknowledgement(
                                HeartbeatAcknowledgementMessage {
                                    server: heartbeat.server,
                                    heartbeat_sequence: heartbeat.sequence,
                                    received_at_ms: heartbeat.sent_at_ms,
                                },
                            ));
                        }
                        other => panic!("unexpected studio message {other:?}"),
                    }
                };
                assert_eq!(request.protocol, CURRENT_PROTOCOL_VERSION);
                assert!(request.request_id.starts_with("studio-project-bundle-"));
                assert_eq!(request.operation, expected);
                match answer {
                    Ok(outcome) => peer.send(&WireMessage::ProjectBundleResponse(
                        fm_protocol::ProjectBundleResponse {
                            protocol: CURRENT_PROTOCOL_VERSION,
                            request_id: request.request_id,
                            outcome,
                        },
                    )),
                    Err(error) => peer.send(&WireMessage::Error(fm_protocol::ErrorMessage {
                        request_id: Some(request.request_id),
                        current_revision: Some(4),
                        error,
                    })),
                }
            }
            peer.acknowledge_heartbeats_until_eof();
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "project-bundle-on-demand-test");
        let _ = receive_state_where(&updates, |state| {
            state.connection_status == StudioConnectionStatus::Ready
        });

        request_sender
            .send(WorkerRequest::Intent(StudioIntent::ProjectBundle {
                operation: fm_protocol::ProjectBundleOperation::Export {
                    source: "/tmp/source.freemix".into(),
                    destination: "/tmp/dest.freemix".into(),
                },
            }))
            .unwrap();
        let exported = receive_state_where(&updates, |state| {
            !state.project_bundle_pending
                && matches!(
                    state.project_bundle_outcome,
                    Some(fm_protocol::ProjectBundleOutcome::Exported { .. })
                )
        });
        assert_eq!(exported.project_bundle_error, None);
        assert!(matches!(
            exported.project_bundle_outcome,
            Some(fm_protocol::ProjectBundleOutcome::Exported {
                assets: 2,
                bytes: 1234,
                ..
            })
        ));

        request_sender
            .send(WorkerRequest::Intent(StudioIntent::ProjectBundle {
                operation: fm_protocol::ProjectBundleOperation::RecentList {
                    file: "/tmp/recent.json".into(),
                },
            }))
            .unwrap();
        let failed = receive_state_where(&updates, |state| {
            !state.project_bundle_pending && state.project_bundle_error.is_some()
        });
        assert_eq!(
            failed.project_bundle_error.as_deref(),
            Some("recent file unreadable")
        );

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    fn receive_project_switch_request(
        peer: &mut HeartbeatPeer,
    ) -> fm_protocol::ProjectSwitchRequest {
        loop {
            let Some(line) = peer.next_line() else {
                panic!("worker closed before sending a project switch request");
            };
            match decode_line(&line).unwrap() {
                WireMessage::ProjectSwitchRequest(request) => {
                    assert_eq!(request.protocol, CURRENT_PROTOCOL_VERSION);
                    assert!(request.request_id.starts_with("studio-project-switch-"));
                    return request;
                }
                WireMessage::Heartbeat(heartbeat) => {
                    peer.send(&WireMessage::HeartbeatAcknowledgement(
                        HeartbeatAcknowledgementMessage {
                            server: heartbeat.server,
                            heartbeat_sequence: heartbeat.sequence,
                            received_at_ms: heartbeat.sent_at_ms,
                        },
                    ));
                }
                other => panic!("unexpected studio message {other:?}"),
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // refusal, accepted switch, and resync in one worker
    fn studio_runs_controlled_project_switch_and_resyncs_to_target_identity() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            let first = receive_project_switch_request(&mut peer);
            assert_eq!(first.operation, fm_protocol::ProjectSwitchOperation::Reload);
            peer.send(&WireMessage::Error(fm_protocol::ErrorMessage {
                request_id: Some(first.request_id),
                current_revision: Some(4),
                error: fm_protocol::StructuredError {
                    code: "project_active".into(),
                    message: "stop recordings and stream destinations first".into(),
                    fields: Vec::new(),
                    retryable: false,
                },
            }));
            let second = receive_project_switch_request(&mut peer);
            assert_eq!(
                second.operation,
                fm_protocol::ProjectSwitchOperation::Open {
                    bundle: "/tmp/next.freemix".into(),
                }
            );
            let target_identity = ServerIdentity {
                engine_id: "project-42".into(),
                project_id: "42".into(),
                state_epoch: 9,
                log_id: "project-42-log".into(),
            };
            peer.send(&WireMessage::ProjectSwitchResponse(
                fm_protocol::ProjectSwitchResponse {
                    protocol: CURRENT_PROTOCOL_VERSION,
                    request_id: second.request_id,
                    kind: fm_protocol::ProjectSwitchKind::Open,
                    target_bundle: "/tmp/next.freemix".into(),
                    target_identity: target_identity.clone(),
                    target_revision: 7,
                },
            ));
            drop(peer);

            let mut reconnected = HeartbeatPeer::accept(&listener);
            let request = reconnected.handshake_request();
            assert_eq!(request.resume_cursor, None);
            let mut response = heartbeat_handshake(HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            });
            response.server = target_identity.clone();
            response.current_revision = 7;
            reconnected.send(&WireMessage::HandshakeResponse(response));
            let mut snapshot = heartbeat_snapshot();
            snapshot.engine = EngineIdentity {
                engine_id: target_identity.engine_id.clone(),
                state_epoch: target_identity.state_epoch,
                log_id: target_identity.log_id.clone(),
            };
            snapshot.revision = 7;
            reconnected.send(&WireMessage::Snapshot(snapshot));
            reconnected.acknowledge_heartbeats_until_eof();
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "project-switch-worker-test");
        let _ = receive_state_where(&updates, |state| {
            state.connection_status == StudioConnectionStatus::Ready
        });

        request_sender
            .send(WorkerRequest::Intent(StudioIntent::ProjectSwitch {
                operation: fm_protocol::ProjectSwitchOperation::Reload,
            }))
            .unwrap();
        let refused = receive_state_where(&updates, |state| {
            !state.project_switch_pending && state.project_switch_error.is_some()
        });
        assert_eq!(
            refused.project_switch_error.as_deref(),
            Some("project_active: stop recordings and stream destinations first")
        );
        assert!(refused.project_switch.is_none());

        request_sender
            .send(WorkerRequest::Intent(StudioIntent::ProjectSwitch {
                operation: fm_protocol::ProjectSwitchOperation::Open {
                    bundle: "/tmp/next.freemix".into(),
                },
            }))
            .unwrap();
        let accepted = receive_state_where(&updates, |state| {
            state.connection_status == StudioConnectionStatus::Ready
                && !state.project_switch_pending
                && state.project_switch.is_some()
        });
        assert_eq!(accepted.project_switch_error, None);
        assert_eq!(accepted.error, None);
        let response = accepted.project_switch.as_ref().unwrap();
        assert_eq!(response.kind, fm_protocol::ProjectSwitchKind::Open);
        assert_eq!(response.target_bundle, "/tmp/next.freemix");
        assert_eq!(response.target_identity.project_id, "42");
        assert_eq!(response.target_revision, 7);
        assert_eq!(
            accepted.view.as_ref().map(|view| view.show_name.as_str()),
            Some("")
        );

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn idle_worker_swallows_stream_status_records_like_meters() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            // Unsolicited lossy record while idle; it must never surface as an
            // "Unexpected idle response" failure.
            peer.send(&WireMessage::StreamStatus(stream_status_message(1)));
            peer.acknowledge_heartbeats_until_eof();
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "stream-status-idle-test");

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        let state = receive_stream_status_state(&updates);
        assert_eq!(state.streams.len(), 1);
        assert_eq!(state.streams[0].name, "rtmp-primary");
        assert!(state.streams[0].desired_running);
        assert_eq!(
            state.stream_status.as_ref().unwrap().samples[0].muxed_bytes,
            2048
        );

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn heartbeat_ack_wait_swallows_stream_status_records() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            peer.acknowledge_heartbeats_with_stream_status_until_eof();
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "stream-status-heartbeat-test");

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        // The record sits between each heartbeat and its acknowledgement, so a
        // failed swallow would abort the wait with an unexpected-event error.
        for _ in 0..4 {
            let state = receive_stream_status_state(&updates);
            assert_eq!(
                state.streams.len(),
                1,
                "snapshot roster must hydrate beside meters"
            );
        }

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn command_wait_swallows_stream_status_without_returning_it_as_a_result() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            let mut command_seen = false;
            loop {
                let Some(line) = peer.next_line() else {
                    return;
                };
                match decode_line(&line).unwrap() {
                    WireMessage::Heartbeat(heartbeat) => {
                        if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                            HeartbeatAcknowledgementMessage {
                                server: heartbeat.server,
                                heartbeat_sequence: heartbeat.sequence,
                                received_at_ms: heartbeat.sent_at_ms,
                            },
                        )) {
                            return;
                        }
                    }
                    WireMessage::Command(command) => {
                        assert!(!command_seen, "worker retried the command unexpectedly");
                        command_seen = true;
                        let accepted_revision = heartbeat_snapshot().revision + 1;
                        // The lossy record arrives mid-command-wait and must be
                        // consumed as status, not mistaken for the result.
                        peer.send(&WireMessage::StreamStatus(stream_status_message(1)));
                        peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                            id: command.id,
                            revision: accepted_revision,
                            scheduled_frame: None,
                        }));
                        peer.send(&WireMessage::Event(command_event(accepted_revision)));
                        peer.send(&WireMessage::RuntimeEvent(command_runtime_event(
                            accepted_revision,
                        )));
                    }
                    other => panic!("unexpected peer message: {other:?}"),
                }
            }
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "stream-status-command-test");

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        request_sender
            .send(WorkerRequest::Intent(StudioIntent::Cut))
            .unwrap();
        let deadline = Instant::now() + HEARTBEAT_TEST_TIMEOUT;
        loop {
            assert!(
                Instant::now() < deadline,
                "command sequence did not complete"
            );
            let state = receive_next_state(&updates);
            assert_eq!(state.connection_status, StudioConnectionStatus::Ready);
            assert!(
                state.error.is_none(),
                "command publication carried an error: {:?}",
                state.error
            );
            if state.pending_commands == 0
                && let Some(status) = &state.stream_status
            {
                assert_eq!(state.streams.len(), 1);
                assert_eq!(status.samples[0].muxed_bytes, 2048);
                break;
            }
        }

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one scripted peer conversation
    fn replay_status_records_never_surface_as_unexpected_responses() {
        // Marks the one status the peer sends mid-command-wait, so the test
        // knows the command's own status was applied and not a heartbeat's.
        const COMMAND_SEQUENCE: u64 = 10_000;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            // Unsolicited lossy replay status while idle; it must never surface
            // as an "Unexpected idle response" failure.
            peer.send(&WireMessage::ReplayStatus(Box::new(replay_status_message(
                1,
            ))));
            let mut sequence = 1;
            let mut command_seen = false;
            loop {
                let Some(line) = peer.next_line() else {
                    return;
                };
                match decode_line(&line).unwrap() {
                    WireMessage::Heartbeat(heartbeat) => {
                        sequence += 1;
                        // The status sits between each heartbeat and its
                        // acknowledgement, so a failed swallow would abort the
                        // wait with an unexpected-event error.
                        if !peer.send_unless_closed(&WireMessage::ReplayStatus(Box::new(
                            replay_status_message(sequence),
                        ))) {
                            return;
                        }
                        if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                            HeartbeatAcknowledgementMessage {
                                server: heartbeat.server,
                                heartbeat_sequence: heartbeat.sequence,
                                received_at_ms: heartbeat.sent_at_ms,
                            },
                        )) {
                            return;
                        }
                    }
                    WireMessage::Command(command) => {
                        assert!(!command_seen, "worker retried the command unexpectedly");
                        command_seen = true;
                        sequence = COMMAND_SEQUENCE;
                        let accepted_revision = heartbeat_snapshot().revision + 1;
                        // The status arrives mid-command-wait and must be
                        // consumed as status, not mistaken for the result.
                        peer.send(&WireMessage::ReplayStatus(Box::new(replay_status_message(
                            sequence,
                        ))));
                        peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                            id: command.id,
                            revision: accepted_revision,
                            scheduled_frame: None,
                        }));
                        peer.send(&WireMessage::Event(command_event(accepted_revision)));
                        peer.send(&WireMessage::RuntimeEvent(command_runtime_event(
                            accepted_revision,
                        )));
                    }
                    other => panic!("unexpected peer message: {other:?}"),
                }
            }
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "replay-status-waits-test");

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        // Idle: every publication before the status hydrates must be clean, so
        // an idle "Unexpected idle response" cannot hide behind a later one.
        let deadline = Instant::now() + HEARTBEAT_TEST_TIMEOUT;
        loop {
            assert!(
                Instant::now() < deadline,
                "idle replay status was not published"
            );
            let state = receive_next_state(&updates);
            assert_eq!(state.connection_status, StudioConnectionStatus::Ready);
            assert!(
                state.error.is_none(),
                "idle publication carried an error: {:?}",
                state.error
            );
            if state.replay.is_some() {
                break;
            }
        }
        // Heartbeat: at least two statuses arrive ahead of their
        // acknowledgements; a failed swallow would publish a fatal error.
        let deadline = Instant::now() + HEARTBEAT_TEST_TIMEOUT;
        loop {
            assert!(
                Instant::now() < deadline,
                "heartbeat replay statuses were not published"
            );
            let state = receive_next_state(&updates);
            assert_eq!(state.connection_status, StudioConnectionStatus::Ready);
            assert!(
                state.error.is_none(),
                "heartbeat publication carried an error: {:?}",
                state.error
            );
            if let Some(status) = &state.replay
                && status.sequence >= 3
            {
                break;
            }
        }
        // Command: the mid-wait status is consumed, not returned as the result.
        request_sender
            .send(WorkerRequest::Intent(StudioIntent::Cut))
            .unwrap();
        let deadline = Instant::now() + HEARTBEAT_TEST_TIMEOUT;
        loop {
            assert!(
                Instant::now() < deadline,
                "command sequence did not complete"
            );
            let state = receive_next_state(&updates);
            assert_eq!(state.connection_status, StudioConnectionStatus::Ready);
            assert!(
                state.error.is_none(),
                "command publication carried an error: {:?}",
                state.error
            );
            if state.pending_commands == 0
                && state
                    .replay
                    .as_ref()
                    .is_some_and(|status| status.sequence >= COMMAND_SEQUENCE)
            {
                break;
            }
        }

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    /// Pixels for one deterministic noise monitor frame; noise defeats QOI
    /// runs so every frame needs more than one `monitor_frame` part.
    fn monitor_frame_pixels(sequence: u64) -> (u16, u16, Vec<u8>) {
        let (width, height) = (128_u16, 72_u16);
        let mut state = 0x9E37_79B9_u32 ^ u32::try_from(sequence).unwrap();
        let pixels = (0..usize::from(width) * usize::from(height) * 3)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state.to_le_bytes()[0]
            })
            .collect();
        (width, height, pixels)
    }

    fn monitor_frame_records(tap: MonitorTap, sequence: u64) -> Vec<WireMessage> {
        let (width, height, pixels) = monitor_frame_pixels(sequence);
        let qoi =
            fm_protocol::encode_qoi_rgb(width, height, &pixels, usize::from(width) * 3, 3).unwrap();
        let parts = fm_protocol::monitor_frame_parts(
            &heartbeat_handshake(HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            })
            .server,
            tap,
            sequence,
            sequence,
            heartbeat_snapshot().inputs[0].input,
            fm_protocol::MonitorFrameOrigin::Simulated,
            width,
            height,
            &qoi,
        );
        assert!(parts.len() >= 2, "test frames must span several parts");
        parts.into_iter().map(WireMessage::MonitorFrame).collect()
    }

    fn assert_monitor_frame(state: &StudioUiState, tap: MonitorTap, sequence: u64) {
        let (image, _) = state.monitor_images[tap.index()]
            .as_ref()
            .expect("monitor frame published");
        assert_eq!(image.tap, tap);
        assert_eq!(image.sequence, sequence);
        assert_eq!(image.origin, fm_protocol::MonitorFrameOrigin::Simulated);
        assert_eq!(image.input, heartbeat_snapshot().inputs[0].input);
        let (width, height, pixels) = monitor_frame_pixels(sequence);
        assert_eq!((image.width, image.height), (width, height));
        let expected = pixels
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect::<Vec<_>>();
        assert_eq!(&image.rgba[..], &expected[..]);
    }

    #[test]
    fn idle_worker_publishes_monitor_frames_to_the_ui_state() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            // Unsolicited lossy frames while idle; neither may surface as an
            // "Unexpected idle response" failure.
            for tap in MonitorTap::ALL {
                for record in monitor_frame_records(tap, 1) {
                    peer.send(&record);
                }
            }
            peer.acknowledge_heartbeats_until_eof();
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "monitor-frame-idle-test");

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        let state = receive_state_where(&updates, |state| {
            state.monitor_images.iter().all(Option::is_some)
        });
        assert_eq!(state.connection_status, StudioConnectionStatus::Ready);
        assert!(state.error.is_none(), "{:?}", state.error);
        for tap in MonitorTap::ALL {
            assert_monitor_frame(&state, tap, 1);
        }

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn heartbeat_ack_wait_swallows_monitor_frames() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            peer.acknowledge_heartbeats_with_monitor_frames_until_eof();
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "monitor-frame-heartbeat-test");

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        // Each frame sits between a heartbeat and its acknowledgement, so a
        // failed swallow would abort the wait with an unexpected-event error.
        for sequence in 1..=4 {
            let state = receive_state_where(&updates, |state| {
                state.monitor_images[MonitorTap::Program.index()]
                    .as_ref()
                    .is_some_and(|(image, _)| image.sequence >= sequence)
            });
            assert_eq!(state.connection_status, StudioConnectionStatus::Ready);
            assert!(state.error.is_none(), "{:?}", state.error);
            let published = state.monitor_images[MonitorTap::Program.index()]
                .as_ref()
                .unwrap()
                .0
                .sequence;
            assert_monitor_frame(&state, MonitorTap::Program, published);
        }

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one scripted peer conversation
    fn command_wait_swallows_monitor_frames_without_counting_them_as_records() {
        // More parts than the command record limit arrive mid-wait; counting
        // them would fail the command.
        const FRAMES_PER_TAP: u64 = 3;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        // Encode every frame before the worker connects: the command wait is
        // bounded by `PEER_WAIT_TIMEOUT`, so the peer must not spend that
        // window generating noise and QOI streams.
        let mid_wait_records = (1..=FRAMES_PER_TAP)
            .flat_map(|sequence| MonitorTap::ALL.map(|tap| monitor_frame_records(tap, sequence)))
            .flatten()
            .collect::<Vec<_>>();
        assert!(mid_wait_records.len() > MAX_COMMAND_RECORDS);
        let post_result_records = monitor_frame_records(MonitorTap::Program, FRAMES_PER_TAP + 1);
        let server = thread::spawn(move || {
            let mut peer = HeartbeatPeer::accept(&listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
            let mut command_seen = false;
            loop {
                let Some(line) = peer.next_line() else {
                    return;
                };
                match decode_line(&line).unwrap() {
                    WireMessage::Heartbeat(heartbeat) => {
                        if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                            HeartbeatAcknowledgementMessage {
                                server: heartbeat.server,
                                heartbeat_sequence: heartbeat.sequence,
                                received_at_ms: heartbeat.sent_at_ms,
                            },
                        )) {
                            return;
                        }
                    }
                    WireMessage::Command(command) => {
                        assert!(!command_seen, "worker retried the command unexpectedly");
                        command_seen = true;
                        let accepted_revision = heartbeat_snapshot().revision + 1;
                        for record in &mid_wait_records {
                            peer.send(record);
                        }
                        peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                            id: command.id,
                            revision: accepted_revision,
                            scheduled_frame: None,
                        }));
                        for record in &post_result_records {
                            peer.send(record);
                        }
                        peer.send(&WireMessage::Event(command_event(accepted_revision)));
                        peer.send(&WireMessage::RuntimeEvent(command_runtime_event(
                            accepted_revision,
                        )));
                    }
                    other => panic!("unexpected peer message: {other:?}"),
                }
            }
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "monitor-frame-command-test");

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        request_sender
            .send(WorkerRequest::Intent(StudioIntent::Cut))
            .unwrap();
        let deadline = Instant::now() + HEARTBEAT_TEST_TIMEOUT;
        loop {
            assert!(
                Instant::now() < deadline,
                "command sequence did not complete"
            );
            let state = receive_next_state(&updates);
            assert_eq!(
                state.connection_status,
                StudioConnectionStatus::Ready,
                "{:?}",
                state.error
            );
            assert!(
                state.error.is_none(),
                "command publication carried an error: {:?}",
                state.error
            );
            if state.pending_commands == 0
                && state.monitor_images[MonitorTap::Program.index()]
                    .as_ref()
                    .is_some_and(|(image, _)| image.sequence == FRAMES_PER_TAP + 1)
            {
                assert_monitor_frame(&state, MonitorTap::Program, FRAMES_PER_TAP + 1);
                assert_monitor_frame(&state, MonitorTap::Preview, FRAMES_PER_TAP);
                break;
            }
        }

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    /// Receives the next publication satisfying `predicate`, tolerating a
    /// notification that was coalesced with a state the caller already took.
    fn receive_state_where(
        updates: &StateUpdates,
        predicate: impl Fn(&StudioUiState) -> bool,
    ) -> StudioUiState {
        loop {
            let state = receive_next_state(updates);
            if predicate(&state) {
                return state;
            }
        }
    }

    /// Receives the next unseen publication. A notification can arrive after
    /// the caller already took the state it announced (the mailbox coalesces
    /// to the latest state), so an empty mailbox waits for the next one.
    fn receive_next_state(updates: &StateUpdates) -> StudioUiState {
        loop {
            updates
                .receiver
                .recv_timeout(HEARTBEAT_TEST_TIMEOUT)
                .unwrap();
            if let Some(state) = updates
                .latest
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                return state;
            }
        }
    }

    /// Answers one scripted start/stop pair per recorder slot in order,
    /// holding each result open until the test confirmed that the dispatched
    /// intent was observed pending for exactly the addressed slot.
    fn serve_worker_recording(
        listener: &TcpListener,
        command_seen: &SyncSender<()>,
        release: &Receiver<()>,
    ) {
        let mut peer = HeartbeatPeer::accept(listener);
        peer.handshake_request();
        peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
            HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            },
        )));
        peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
        let mut revision = heartbeat_snapshot().revision;
        for (sequence, recorder, active) in
            [(1, 1_u8, true), (2, 1, false), (3, 2, true), (4, 2, false)]
        {
            loop {
                let Some(line) = peer.next_line() else {
                    return;
                };
                match decode_line(&line).unwrap() {
                    WireMessage::Heartbeat(heartbeat) => {
                        if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                            HeartbeatAcknowledgementMessage {
                                server: heartbeat.server,
                                heartbeat_sequence: heartbeat.sequence,
                                received_at_ms: heartbeat.sent_at_ms,
                            },
                        )) {
                            return;
                        }
                    }
                    WireMessage::Command(command) => {
                        let expected = if active {
                            CommandPayload::RecordStart {
                                recorder: wire_recorder(recorder),
                            }
                        } else {
                            CommandPayload::RecordStop {
                                recorder: wire_recorder(recorder),
                            }
                        };
                        assert_eq!(command.payload, expected);
                        assert_eq!(command.expected_revision, Some(revision));
                        command_seen.send(()).unwrap();
                        release.recv_timeout(HEARTBEAT_TEST_TIMEOUT).unwrap();
                        revision += 1;
                        peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                            id: command.id,
                            revision,
                            scheduled_frame: None,
                        }));
                        peer.send(&WireMessage::Event(recording_event(
                            revision, recorder, active,
                        )));
                        peer.send(&WireMessage::RuntimeEvent(recording_runtime_event(
                            revision, sequence,
                        )));
                        break;
                    }
                    other => panic!("unexpected peer message: {other:?}"),
                }
            }
        }
        // The test shuts the worker down as soon as every command resolved, so
        // a closed pipe while answering the final heartbeats simply ends this
        // scripted peer instead of failing the join.
        loop {
            let Some(line) = peer.next_line() else {
                return;
            };
            let WireMessage::Heartbeat(heartbeat) = decode_line(&line).unwrap() else {
                panic!("expected heartbeat");
            };
            if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                HeartbeatAcknowledgementMessage {
                    server: heartbeat.server,
                    heartbeat_sequence: heartbeat.sequence,
                    received_at_ms: heartbeat.sent_at_ms,
                },
            )) {
                return;
            }
        }
    }

    #[test]
    fn worker_recording_intents_send_slot_payloads_and_track_pending_per_slot() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (command_seen, command_seen_receiver) = sync_channel(4);
        let (release, release_receiver) = sync_channel(4);
        let server = thread::spawn(move || {
            serve_worker_recording(&listener, &command_seen, &release_receiver);
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "recording-intent-test");

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        let mut desired = [false, false];
        for (slot, active) in [(1_u8, true), (1, false), (2, true), (2, false)] {
            let index = usize::from(slot) - 1;
            let action = if active {
                RecordingAction::Start(wire_recorder(slot))
            } else {
                RecordingAction::Stop(wire_recorder(slot))
            };
            request_sender
                .send(WorkerRequest::Intent(StudioIntent::Recording(action)))
                .unwrap();
            command_seen_receiver
                .recv_timeout(HEARTBEAT_TEST_TIMEOUT)
                .unwrap();
            // Only the addressed slot reports pending while its command is
            // unresolved; the confirmed roster is unchanged.
            let mut expected_pending = [false, false];
            expected_pending[index] = true;
            let dispatched = receive_state_where(&updates, |state| state.recording_pending[index]);
            assert_eq!(dispatched.connection_status, StudioConnectionStatus::Ready);
            assert_eq!(dispatched.recording_pending, expected_pending);
            assert_eq!(dispatched.recording_desired, desired);
            assert_eq!(dispatched.pending_commands, 1);
            assert!(
                dispatched.error.is_none(),
                "recording dispatch carried an error: {:?}",
                dispatched.error
            );
            release.send(()).unwrap();
            desired[index] = active;
            let resolved = receive_state_where(&updates, |state| {
                !state.recording_pending.iter().any(|pending| *pending)
                    && state.pending_commands == 0
                    && state
                        .view
                        .as_ref()
                        .is_some_and(|view| view.recordings == recording_roster(desired))
            });
            assert_eq!(resolved.recording_desired, desired);
            assert_eq!(resolved.connection_status, StudioConnectionStatus::Ready);
            assert!(
                resolved.error.is_none(),
                "recording resolution carried an error: {:?}",
                resolved.error
            );
        }

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    /// An inline grade warmed to `temperature`.
    fn warm_source(temperature: i32) -> fm_protocol::WireGradeSource {
        let mut document = fm_ui_model::grade_editor::GradeDocument::default();
        document
            .set_param(
                fm_ui_model::grade_editor::GradeParam::Temperature,
                temperature,
            )
            .unwrap();
        fm_protocol::WireGradeSource::Inline(Box::new(document.grade().clone()))
    }

    /// Answers the first grade command by applying it (accepted, then its
    /// `grade_changed` event and runtime realization) and refuses the
    /// second as the project padlock would.
    fn serve_worker_grades(listener: &TcpListener) {
        let mut peer = HeartbeatPeer::accept(listener);
        peer.handshake_request();
        peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
            HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            },
        )));
        peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
        let input = heartbeat_snapshot().inputs[0].input;
        let mut answered = 0;
        loop {
            let Some(line) = peer.next_line() else {
                return;
            };
            match decode_line(&line).unwrap() {
                WireMessage::Heartbeat(heartbeat) => {
                    if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                        HeartbeatAcknowledgementMessage {
                            server: heartbeat.server,
                            heartbeat_sequence: heartbeat.sequence,
                            received_at_ms: heartbeat.sent_at_ms,
                        },
                    )) {
                        return;
                    }
                }
                WireMessage::Command(command) if answered == 0 => {
                    let source = warm_source(300);
                    assert_eq!(
                        command.payload,
                        CommandPayload::SetInputGrade {
                            input,
                            source: Some(source.clone()),
                            gesture: None,
                        }
                    );
                    assert_eq!(command.expected_revision, Some(4));
                    answered += 1;
                    peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                        id: command.id,
                        revision: 5,
                        scheduled_frame: None,
                    }));
                    peer.send(&WireMessage::Event(EventMessage {
                        edit_history: fm_protocol::EditHistoryStatus::EMPTY,
                        cursor: EventCursor {
                            engine: heartbeat_snapshot().engine,
                            revision: 5,
                        },
                        payload: EventPayload::GradeChanged(fm_protocol::GradeChange::Input {
                            input,
                            source: Some(source),
                        }),
                    }));
                    peer.send(&WireMessage::RuntimeEvent(recording_runtime_event(5, 1)));
                }
                WireMessage::Command(command) => {
                    assert_eq!(
                        command.payload,
                        CommandPayload::SetProgramGrade {
                            source: None,
                            gesture: None,
                        }
                    );
                    answered += 1;
                    peer.send(&WireMessage::CommandResult(CommandResult::Rejected {
                        id: command.id,
                        code: "conflict".to_owned(),
                        message: "the project is locked".to_owned(),
                        fields: vec![fm_protocol::FieldIssue {
                            field: "project".to_owned(),
                            code: "project_locked".to_owned(),
                            message: "the project padlock is engaged".to_owned(),
                        }],
                        current_revision: 5,
                        retryable: false,
                        reason: None,
                    }));
                }
                other => panic!("unexpected peer message: {other:?}"),
            }
        }
    }

    #[test]
    fn worker_grade_edits_round_trip_into_the_replicated_grading() {
        use fm_ui_model::grade_editor::{GradeBinding, GradeParam, GradeTarget};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || serve_worker_grades(&listener));
        let (request_sender, updates, worker) = spawn_existing_worker(address, "grade-test");
        let ready = receive_state_where(&updates, |state| {
            state.connection_status == StudioConnectionStatus::Ready
                && state.project_state.is_some()
        });
        let target = GradeTarget::Input(fm_types::InputId::new(NonZeroU128::new(2).unwrap()));
        let grading = ready.project_state.as_ref().unwrap().grading().clone();
        assert!(grading.inputs.is_empty());

        // The Colour window's binding turns an edit into the grade command.
        let mut binding = GradeBinding::new(target, &grading, 4);
        binding
            .document_mut()
            .set_param(GradeParam::Temperature, 300)
            .unwrap();
        let command = binding.poll(Duration::ZERO, true).unwrap();
        request_sender
            .send(WorkerRequest::Intent(StudioIntent::Grade(command)))
            .unwrap();
        let applied = receive_state_where(&updates, |state| {
            state.pending_commands == 0
                && state
                    .project_state
                    .as_ref()
                    .is_some_and(|project| !project.grading().inputs.is_empty())
        });
        assert!(applied.error.is_none(), "{:?}", applied.error);
        let grading = applied.project_state.as_ref().unwrap().grading();
        assert_eq!(
            grading.inputs[&fm_types::InputId::new(NonZeroU128::new(2).unwrap())],
            warm_source(300)
        );
        // The authority now has the draft: the binding is on air.
        binding.sync(grading, 5);
        assert_eq!(
            binding.status(),
            fm_ui_model::grade_editor::GradeSyncStatus::OnAir
        );

        // A refused grade is published once with its target for the window.
        request_sender
            .send(WorkerRequest::Intent(StudioIntent::Grade(
                GradeCommand::Set {
                    target: GradeTarget::Program,
                    source: None,
                    gesture: None,
                },
            )))
            .unwrap();
        let refused = receive_state_where(&updates, |state| state.grade_refusal.is_some());
        assert_eq!(
            refused.grade_refusal.as_ref().unwrap().target,
            Some(GradeTarget::Program)
        );
        assert!(
            refused
                .error
                .as_deref()
                .is_some_and(|error| error.contains("project_locked")),
            "{:?}",
            refused.error
        );

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    /// A peer that refuses every command as padlocked.
    fn serve_worker_refusals(listener: &TcpListener) {
        let mut peer = HeartbeatPeer::accept(listener);
        peer.handshake_request();
        peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
            HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            },
        )));
        peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
        loop {
            let Some(line) = peer.next_line() else {
                return;
            };
            match decode_line(&line).unwrap() {
                WireMessage::Heartbeat(heartbeat) => {
                    if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                        HeartbeatAcknowledgementMessage {
                            server: heartbeat.server,
                            heartbeat_sequence: heartbeat.sequence,
                            received_at_ms: heartbeat.sent_at_ms,
                        },
                    )) {
                        return;
                    }
                }
                WireMessage::Command(command) => {
                    peer.send(&WireMessage::CommandResult(CommandResult::Rejected {
                        id: command.id,
                        code: "conflict".to_owned(),
                        message: "the project is locked".to_owned(),
                        fields: vec![fm_protocol::FieldIssue {
                            field: "project".to_owned(),
                            code: "project_locked".to_owned(),
                            message: "the project padlock is engaged".to_owned(),
                        }],
                        current_revision: 4,
                        reason: None,
                        retryable: false,
                    }));
                }
                other => panic!("unexpected peer message: {other:?}"),
            }
        }
    }

    /// OR-011: a refused display-output set is answered to the Fullscreen
    /// outputs dialog per slot, with the reason, on every publication.
    #[test]
    fn worker_display_output_refusals_are_answered_per_slot() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || serve_worker_refusals(&listener));
        let (request_sender, updates, worker) = spawn_existing_worker(address, "display-test");
        receive_state_where(&updates, |state| {
            state.connection_status == StudioConnectionStatus::Ready
        });
        let slot = fm_protocol::DisplayOutputSlot::new(2).unwrap();
        request_sender
            .send(WorkerRequest::Intent(StudioIntent::SetDisplayOutput {
                slot,
                config: Box::new(fm_protocol::DisplayOutputConfig::program_on(
                    fm_protocol::DisplaySelector::Index(1),
                )),
            }))
            .unwrap();
        let refused =
            receive_state_where(&updates, |state| state.display_output_answers[1].is_some());
        assert_eq!(refused.display_output_answers[0], None);
        let answer = refused.display_output_answers[1].as_ref().unwrap();
        assert_eq!(answer.slot, slot);
        assert!(
            answer
                .outcome
                .as_ref()
                .is_err_and(|reason| reason.contains("project_locked")),
            "{answer:?}"
        );
        // A later answer for the slot replaces it.
        request_sender
            .send(WorkerRequest::Intent(StudioIntent::ClearDisplayOutput {
                slot,
            }))
            .unwrap();
        let cleared = receive_state_where(&updates, |state| {
            state.display_output_answers[1]
                .as_ref()
                .is_some_and(|next| next.command_id != answer.command_id)
        });
        assert!(
            cleared.display_output_answers[1]
                .as_ref()
                .unwrap()
                .outcome
                .is_err()
        );

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    fn media_status(
        state: fm_protocol::MediaTransportState,
        position: u64,
    ) -> fm_protocol::MediaStatus {
        fm_protocol::MediaStatus {
            input: heartbeat_snapshot().inputs[0].input,
            settings: fm_protocol::MediaSettingsStatus::default(),
            transport: fm_protocol::MediaTransportStatus {
                available: true,
                state,
                position,
                position_time: fm_protocol::MediaTime {
                    numerator: u128::from(position),
                    denominator: 25,
                }
                .reduced(),
                playable_end: 250,
                frames: 250,
                complete: true,
                loops: 0,
                audio_track: None,
                tracks: Vec::new(),
                source_rate: Some(fm_types::FrameRate::new(25, 1).unwrap()),
                fault: None,
            },
        }
    }

    /// IN-003: the snapshot's `media_state` completes the sync, a media
    /// intent goes out as its `media_*` command, and `media_changed` plus
    /// `media` runtime events keep the replicated transport current.
    fn serve_worker_media(listener: &TcpListener) {
        use fm_protocol::{MediaOperation, MediaSeekTarget, MediaTransportState};
        let mut peer = HeartbeatPeer::accept(listener);
        peer.handshake_request();
        peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
            HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            },
        )));
        peer.send(&WireMessage::Snapshot(SnapshotMessage {
            production_clocks: Vec::new(),
            media_states: 1,
            paged_states: 0,
            cue_list_states: 0,
            script_states: 0,
            shortcut_states: 0,
            still_states: 0,
            media_list_states: 0,
            input_categories: Vec::new(),
            ..heartbeat_snapshot()
        }));
        peer.send(&WireMessage::MediaState(fm_protocol::MediaStateMessage {
            revision: 4,
            frame: 0,
            status: media_status(MediaTransportState::Stopped, 0),
        }));
        let input = heartbeat_snapshot().inputs[0].input;
        loop {
            let Some(line) = peer.next_line() else {
                return;
            };
            match decode_line(&line).unwrap() {
                WireMessage::Heartbeat(heartbeat) => {
                    if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                        HeartbeatAcknowledgementMessage {
                            server: heartbeat.server,
                            heartbeat_sequence: heartbeat.sequence,
                            received_at_ms: heartbeat.sent_at_ms,
                        },
                    )) {
                        return;
                    }
                }
                WireMessage::Command(command) => {
                    let operation = MediaOperation::Seek(MediaSeekTarget::Frame(40));
                    assert_eq!(command.payload, CommandPayload::Media { input, operation });
                    peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                        id: command.id,
                        revision: 5,
                        scheduled_frame: Some(1),
                    }));
                    peer.send(&WireMessage::Event(EventMessage {
                        edit_history: fm_protocol::EditHistoryStatus::EMPTY,
                        cursor: EventCursor {
                            engine: heartbeat_snapshot().engine,
                            revision: 5,
                        },
                        payload: EventPayload::MediaChanged {
                            frame: 1,
                            operation,
                            status: Box::new(media_status(MediaTransportState::Stopped, 40)),
                        },
                    }));
                    peer.send(&WireMessage::RuntimeEvent(RuntimeEventMessage {
                        event: RuntimeLifecycleEvent::Media {
                            frame: 2,
                            events: vec![fm_protocol::MediaEvent::Resumed { frame: 40 }],
                            status: Box::new(media_status(MediaTransportState::Playing, 41)),
                        },
                        ..recording_runtime_event(5, 1)
                    }));
                }
                other => panic!("unexpected peer message: {other:?}"),
            }
        }
    }

    #[test]
    fn worker_media_intents_send_media_commands_and_replicate_the_transport() {
        use fm_protocol::{MediaOperation, MediaSeekTarget, MediaTransportState};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || serve_worker_media(&listener));
        let (request_sender, updates, worker) = spawn_existing_worker(address, "media-test");
        let input = fm_types::InputId::new(NonZeroU128::new(2).unwrap());
        let ready = receive_state_where(&updates, |state| {
            state.connection_status == StudioConnectionStatus::Ready
                && state.project_state.is_some()
        });
        let media = ready.project_state.as_ref().unwrap().media();
        assert_eq!(media[&input].transport.state, MediaTransportState::Stopped);

        request_sender
            .send(WorkerRequest::Intent(StudioIntent::Media {
                input,
                operation: MediaOperation::Seek(MediaSeekTarget::Frame(40)),
            }))
            .unwrap();
        let playing = receive_state_where(&updates, |state| {
            state.project_state.as_ref().is_some_and(|project| {
                project
                    .media_status(input)
                    .is_some_and(|status| status.transport.state == MediaTransportState::Playing)
            })
        });
        assert!(playing.error.is_none(), "{:?}", playing.error);
        let status = playing
            .project_state
            .as_ref()
            .unwrap()
            .media_status(input)
            .unwrap();
        assert_eq!(status.transport.position, 41);

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn queued_grade_drafts_of_one_target_coalesce_to_the_latest() {
        use fm_ui_model::grade_editor::GradeTarget;
        let set = |target, temperature| {
            StudioIntent::Grade(GradeCommand::Set {
                target,
                source: Some(warm_source(temperature)),
                gesture: None,
            })
        };
        let mut pending = PendingIntents::new();
        pending.push(set(GradeTarget::Program, 100)).unwrap();
        pending.push(set(GradeTarget::Program, 200)).unwrap();
        let input = GradeTarget::Input(fm_types::InputId::new(NonZeroU128::new(2).unwrap()));
        pending.push(set(input, 300)).unwrap();
        pending.push(set(input, 400)).unwrap();
        let queued: Vec<_> = pending.intents.iter().cloned().collect();
        assert_eq!(
            queued,
            vec![set(GradeTarget::Program, 200), set(input, 400)]
        );
    }

    #[test]
    fn queued_strip_dsp_sets_of_one_drag_coalesce_to_the_latest() {
        use fm_types::strip_dsp::{StripDsp, StripDspTarget};
        let input = StripDspTarget::Input(fm_types::InputId::new(NonZeroU128::new(2).unwrap()));
        let gesture = |token: u64, continues| fm_protocol::GradeGesture {
            token: core::num::NonZeroU64::new(token).unwrap(),
            continues,
        };
        let set = |target, threshold, gesture| {
            let mut chain = StripDsp::DEFAULT;
            chain.compressor.enabled = true;
            chain.compressor.threshold_millidb = threshold;
            StudioIntent::AudioMixer(fm_ui_model::strip_dsp::set_operation(
                target, chain, gesture,
            ))
        };
        let mut pending = PendingIntents::new();
        pending
            .push(set(input, -10_000, Some(gesture(7, false))))
            .unwrap();
        pending
            .push(set(input, -20_000, Some(gesture(7, true))))
            .unwrap();
        // Another drag, and another target, keep their own sets.
        pending
            .push(set(input, -30_000, Some(gesture(8, false))))
            .unwrap();
        pending
            .push(set(StripDspTarget::Master, -5_000, None))
            .unwrap();
        let queued: Vec<_> = pending.intents.iter().cloned().collect();
        assert_eq!(
            queued,
            vec![
                // The drag's first set keeps opening it, with the latest chain.
                set(input, -20_000, Some(gesture(7, false))),
                set(input, -30_000, Some(gesture(8, false))),
                set(StripDspTarget::Master, -5_000, None),
            ]
        );
    }

    #[test]
    fn lut_files_over_the_protocol_limit_are_not_read() {
        let directory = std::env::temp_dir().join(format!(
            "freemix-studio-lut-{}-{}",
            std::process::id(),
            NEXT_WORKER_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let small = directory.join("small.cube");
        std::fs::write(&small, "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n").unwrap();
        assert_eq!(
            read_grade_lut(&small),
            GradeLutFile::Text("LUT_1D_SIZE 2\n0 0 0\n1 1 1\n".to_owned())
        );
        let large = directory.join("large.cube");
        std::fs::write(&large, vec![b'#'; 32 * 1024 + 1]).unwrap();
        assert_eq!(
            read_grade_lut(&large),
            GradeLutFile::TooLarge {
                bytes: 32 * 1024 + 1
            }
        );
        let binary = directory.join("binary.cube");
        std::fs::write(&binary, [0xff, 0xfe]).unwrap();
        assert_eq!(read_grade_lut(&binary), GradeLutFile::NotText);
        assert!(matches!(
            read_grade_lut(&directory.join("missing.cube")),
            GradeLutFile::Unreadable(_)
        ));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    fn stream_target_40() -> WireStreamTargetId {
        WireStreamTargetId::new(NonZeroU128::new(40).unwrap())
    }

    fn streams_event(revision: u64, desired_running: bool) -> EventMessage {
        EventMessage {
            edit_history: fm_protocol::EditHistoryStatus::EMPTY,
            cursor: EventCursor {
                engine: EngineIdentity {
                    engine_id: "e".into(),
                    state_epoch: 1,
                    log_id: "l".into(),
                },
                revision,
            },
            payload: EventPayload::StreamsChanged {
                streams: vec![fm_protocol::StreamStatus {
                    target: stream_target_40(),
                    name: "rtmp-primary".into(),
                    desired_running,
                    realized: StreamRealizedState::Starting,
                    detail: None,
                }],
            },
        }
    }

    /// Answers a scripted stop then start of stream target 40, holding each
    /// result open until the test observed that target pending.
    fn serve_worker_streams(
        listener: &TcpListener,
        command_seen: &SyncSender<()>,
        release: &Receiver<()>,
    ) {
        let mut peer = HeartbeatPeer::accept(listener);
        peer.handshake_request();
        peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
            HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            },
        )));
        peer.send(&WireMessage::Snapshot(heartbeat_snapshot()));
        let mut revision = heartbeat_snapshot().revision;
        let mut script = [false, true].into_iter();
        let mut next = script.next();
        loop {
            let Some(line) = peer.next_line() else {
                return;
            };
            match decode_line(&line).unwrap() {
                WireMessage::Heartbeat(heartbeat) => {
                    // The test may shut down while heartbeats are in flight.
                    if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                        HeartbeatAcknowledgementMessage {
                            server: heartbeat.server,
                            heartbeat_sequence: heartbeat.sequence,
                            received_at_ms: heartbeat.sent_at_ms,
                        },
                    )) {
                        return;
                    }
                }
                WireMessage::Command(command) => {
                    let start = next.expect("no more scripted stream commands");
                    let expected = if start {
                        CommandPayload::StreamStart {
                            target: stream_target_40(),
                        }
                    } else {
                        CommandPayload::StreamStop {
                            target: stream_target_40(),
                        }
                    };
                    assert_eq!(command.payload, expected);
                    assert_eq!(command.expected_revision, Some(revision));
                    command_seen.send(()).unwrap();
                    release.recv_timeout(HEARTBEAT_TEST_TIMEOUT).unwrap();
                    revision += 1;
                    peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                        id: command.id,
                        revision,
                        scheduled_frame: None,
                    }));
                    peer.send(&WireMessage::Event(streams_event(revision, start)));
                    peer.send(&WireMessage::RuntimeEvent(recording_runtime_event(
                        revision,
                        revision - heartbeat_snapshot().revision,
                    )));
                    next = script.next();
                }
                other => panic!("unexpected peer message: {other:?}"),
            }
        }
    }

    #[test]
    fn worker_stream_intents_send_target_payloads_and_track_pending_per_target() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (command_seen, command_seen_receiver) = sync_channel(2);
        let (release, release_receiver) = sync_channel(2);
        let server = thread::spawn(move || {
            serve_worker_streams(&listener, &command_seen, &release_receiver);
        });
        let (request_sender, updates, worker) =
            spawn_existing_worker(address, "stream-intent-test");

        receive_connection_state(&updates, StudioConnectionStatus::Ready);
        for start in [false, true] {
            let action = if start {
                StreamAction::Start(stream_target_40())
            } else {
                StreamAction::Stop(stream_target_40())
            };
            request_sender
                .send(WorkerRequest::Intent(StudioIntent::Stream(action)))
                .unwrap();
            command_seen_receiver
                .recv_timeout(HEARTBEAT_TEST_TIMEOUT)
                .unwrap();
            let dispatched =
                receive_state_where(&updates, |state| !state.stream_pending.is_empty());
            assert_eq!(dispatched.stream_pending, vec![stream_target_40()]);
            // The scripted session grants no permissions; with `transition`
            // granted, the pending target still blocks a second action.
            let permitted = dispatched.clone().with_switcher_permissions(true, true);
            assert_eq!(fm_ui_egui::stream_action(&permitted, action), None);
            assert_eq!(dispatched.streams[0].desired_running, !start);
            assert!(
                dispatched.error.is_none(),
                "stream dispatch carried an error: {:?}",
                dispatched.error
            );
            release.send(()).unwrap();
            let resolved = receive_state_where(&updates, |state| {
                state.stream_pending.is_empty()
                    && state.pending_commands == 0
                    && state
                        .streams
                        .first()
                        .is_some_and(|stream| stream.desired_running == start)
            });
            assert!(
                resolved.error.is_none(),
                "stream resolution carried an error: {:?}",
                resolved.error
            );
            // The confirmed roster now offers the opposite action.
            let opposite = if start {
                StreamAction::Stop(stream_target_40())
            } else {
                StreamAction::Start(stream_target_40())
            };
            let permitted = resolved.with_switcher_permissions(true, true);
            assert_eq!(
                fm_ui_egui::stream_action(&permitted, opposite),
                Some(opposite)
            );
        }

        request_sender.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn queued_audio_edits_merge_with_the_latest_confirmed_strip() {
        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let snapshot = heartbeat_snapshot();
        let input = snapshot.inputs[0].input.to_domain();
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(project, snapshot))
            .unwrap();
        let confirmed = model.view().unwrap();
        assert_eq!(
            resolve_input_audio_strip(
                Some(&confirmed),
                input,
                InputAudioStripUpdate {
                    muted: Some(true),
                    ..InputAudioStripUpdate::default()
                },
            ),
            Ok(CommandPayload::SetInputAudioStrip {
                pan_basis_points: 0,
                input: WireInputId::from_domain(input),
                gain_millidb: 0,
                balance_basis_points: 0,
                muted: true,
                soloed: false,
                follow_video: false,
                delay_samples: 0,
                sends: fm_types::audio_bus::AudioSends::MASTER,
            })
        );
        let mut input_audio_strips = confirmed.input_audio_strips.clone();
        input_audio_strips[0].muted = true;
        let mut cursor = confirmed.cursor.clone();
        cursor.revision = cursor.revision.checked_next().unwrap();
        model
            .apply_event(DurableProjectEvent {
                edit_history: fm_protocol::EditHistoryStatus::EMPTY,
                cursor,
                change: DurableChange::DesiredSwitcher {
                    selection: confirmed.switcher.desired,
                    manual_transition: confirmed.switcher.desired_manual_transition,
                    fade_to_black: confirmed.switcher.desired_fade_to_black,
                    overlays: confirmed.desired_overlays.clone(),
                    input_audio_strips,
                },
            })
            .unwrap();
        let confirmed = model.view().unwrap();
        assert_eq!(
            resolve_input_audio_strip(
                Some(&confirmed),
                input,
                InputAudioStripUpdate {
                    soloed: Some(true),
                    ..InputAudioStripUpdate::default()
                },
            ),
            Ok(CommandPayload::SetInputAudioStrip {
                pan_basis_points: 0,
                input: WireInputId::from_domain(input),
                gain_millidb: 0,
                balance_basis_points: 0,
                muted: true,
                soloed: true,
                follow_video: false,
                delay_samples: 0,
                sends: fm_types::audio_bus::AudioSends::MASTER,
            })
        );
    }

    #[test]
    fn input_moves_resolve_each_step_from_latest_confirmed_order() {
        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let ids = [2_u128, 3, 4].map(|id| WireInputId::new(NonZeroU128::new(id).unwrap()));
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(
                project,
                heartbeat_snapshot(),
            ))
            .unwrap();
        let mut first = model.view().unwrap();
        first.inputs = ids.map(WireInputId::to_domain).to_vec();
        let first_payload = intent_payload(
            StudioIntent::MoveInput {
                input: ids[0].to_domain(),
                direction: InputMoveDirection::Down,
            },
            Some(&first),
        )
        .unwrap();
        assert_eq!(
            first_payload,
            CommandPayload::ReorderInputs {
                inputs: vec![ids[1], ids[0], ids[2]]
            }
        );
        let mut latest = first.clone();
        latest.inputs = vec![ids[1].to_domain(), ids[0].to_domain(), ids[2].to_domain()];
        assert_eq!(
            intent_payload(
                StudioIntent::MoveInput {
                    input: ids[0].to_domain(),
                    direction: InputMoveDirection::Down,
                },
                Some(&latest),
            ),
            Ok(CommandPayload::ReorderInputs {
                inputs: vec![ids[1], ids[2], ids[0]]
            })
        );
    }

    /// SW-006: a designer's live scene layer edit is sent as the
    /// `scene_layer` command it carries, with no expected revision (a drag
    /// sends several before the first is replicated).
    #[test]
    fn scene_layer_intents_send_the_edit_without_a_base_revision() {
        use fm_protocol::{
            SceneLayerEdit, SceneLayerOperation, WireLayerGeometry, WireSceneId, WireSceneLayerId,
        };
        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(
                project,
                heartbeat_snapshot(),
            ))
            .unwrap();
        let view = model.view().unwrap();
        let edit = SceneLayerEdit {
            scene: WireSceneId::new(NonZeroU128::new(11).unwrap()),
            layer: WireSceneLayerId::new(core::num::NonZeroU32::new(2).unwrap()),
            operation: SceneLayerOperation::SetGeometry(WireLayerGeometry {
                x: 10,
                y: 20,
                width: 640,
                height: 360,
                quarter_turns: 0,
                tilt_millidegrees: 12_500,
                anchor_x: 0,
                anchor_y: 10_000,
            }),
            continues: true,
            gesture: 3,
        };
        let intent = StudioIntent::SceneLayer(edit.clone());
        assert!(carries_base_revision(&intent));
        assert!(!carries_base_revision(&StudioIntent::RemoveInput {
            input: view.inputs[0]
        }));
        assert_eq!(
            intent_payload(intent, Some(&view)),
            Ok(CommandPayload::SceneLayer(edit))
        );
    }

    #[test]
    fn input_catalogue_intents_map_to_add_and_remove_payloads() {
        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(
                project,
                heartbeat_snapshot(),
            ))
            .unwrap();
        let view = model.view().unwrap();
        let existing = view.inputs[0];
        let fresh = WireInputId::new(NonZeroU128::new(9).unwrap());
        let source = fm_protocol::LiveInputSource::Solid {
            red: 1,
            green: 2,
            blue: 3,
            alpha: 255,
        };
        assert_eq!(
            intent_payload(
                StudioIntent::AddInput {
                    input: fresh.to_domain(),
                    name: "Solid Colour 1".to_owned(),
                    source: source.clone(),
                },
                Some(&view),
            ),
            Ok(CommandPayload::AddInput {
                input: fresh,
                name: "Solid Colour 1".to_owned(),
                source,
            })
        );
        // A reused identifier is refused before sending.
        assert!(
            intent_payload(
                StudioIntent::AddInput {
                    input: existing,
                    name: "Bars".to_owned(),
                    source: fm_protocol::LiveInputSource::Bars,
                },
                Some(&view),
            )
            .unwrap_err()
            .contains("already exists")
        );
        assert_eq!(
            intent_payload(StudioIntent::RemoveInput { input: existing }, Some(&view)),
            Ok(CommandPayload::RemoveInput {
                input: WireInputId::from_domain(existing),
            })
        );
        assert_eq!(
            intent_payload(
                StudioIntent::RemoveInput {
                    input: fresh.to_domain()
                },
                Some(&view)
            ),
            Err("Input no longer exists".to_owned())
        );
        assert!(intent_payload(StudioIntent::RemoveInput { input: existing }, None).is_err());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one table of operations
    fn input_lifecycle_intents_map_to_lifecycle_payloads() {
        use fm_protocol::{
            ImportItemSpec, InputColorLabel, InputLifecycleOperation as Op, WireInputSource,
        };
        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(
                project,
                heartbeat_snapshot(),
            ))
            .unwrap();
        let view = model.view().unwrap();
        let existing = WireInputId::from_domain(view.inputs[0]);
        let fresh = WireInputId::new(NonZeroU128::new(90).unwrap());
        let send =
            |operation: Op| intent_payload(StudioIntent::InputLifecycle(operation), Some(&view));
        for operation in [
            Op::Duplicate {
                source: existing,
                input: fresh,
                name: None,
            },
            Op::ReplaceSource {
                input: existing,
                source: WireInputSource::Media {
                    uri: "/media/clip.mov".into(),
                },
            },
            Op::SetCategory {
                input: existing,
                category: None,
            },
            Op::SetColor {
                input: existing,
                color: Some(InputColorLabel::Teal),
            },
            Op::SetPaused {
                input: existing,
                paused: true,
            },
            Op::SetClosed {
                input: existing,
                closed: true,
            },
            Op::SetCategories {
                categories: vec![fm_protocol::InputCategoryStatus {
                    id: 1,
                    name: "Cameras".into(),
                }],
            },
            Op::Import {
                items: vec![ImportItemSpec {
                    input: fresh,
                    name: None,
                    uri: "/media/a.mov".into(),
                }],
            },
            Op::RemoveInputs {
                inputs: vec![existing],
            },
        ] {
            assert_eq!(
                send(operation.clone()),
                Ok(CommandPayload::InputLifecycle(operation))
            );
        }
        // An edited input that is gone, or a new id already in use, is
        // refused before sending.
        assert_eq!(
            send(Op::SetPaused {
                input: fresh,
                paused: true
            }),
            Err("Input no longer exists".to_owned())
        );
        assert_eq!(
            send(Op::Duplicate {
                source: fresh,
                input: WireInputId::new(NonZeroU128::new(91).unwrap()),
                name: None,
            }),
            Err("Input no longer exists".to_owned())
        );
        assert!(
            send(Op::Import {
                items: vec![ImportItemSpec {
                    input: existing,
                    name: None,
                    uri: "/media/a.mov".into(),
                }],
            })
            .unwrap_err()
            .contains("already exists")
        );
        assert!(
            intent_payload(
                StudioIntent::InputLifecycle(Op::SetCategories {
                    categories: Vec::new()
                }),
                None
            )
            .is_err()
        );
    }

    /// A typed reason (Protocol 2.45) rides along with a catalogue refusal,
    /// and the Spanish console words it instead of the daemon's English text.
    fn assert_spanish_scene_layer_refusal(client: &Client, remove_id: &str) {
        let scene_layer = fm_protocol::RefusalReason::InputInUse {
            input: 2,
            usage: fm_protocol::InputUse::SceneLayer { scene: 100 },
        };
        let typed = CommandResult::Rejected {
            id: remove_id.to_owned(),
            code: "conflict".to_owned(),
            message: "input 2 cannot be removed: it is a layer source of scene 100".to_owned(),
            fields: Vec::new(),
            current_revision: 4,
            retryable: false,
            reason: Some(scene_layer.clone()),
        };
        let refusal = catalogue_refusal(client, remove_id, &typed).unwrap();
        assert_eq!(refusal.typed_reason, Some(scene_layer.clone()));
        let spanish = fm_ui_model::i18n::Locale::new(fm_ui_model::i18n::Language::Spanish);
        assert_eq!(
            fm_ui_egui::catalogue_refusal_message(spanish, &refusal, "Camera 1 Wide"),
            "Baja rechazada: «Camera 1 Wide» es una fuente de capa de la \
             escena 100. Quite esa capa de la escena primero."
        );
        let notice = CommandRefusalNotice::from_result(&typed).unwrap();
        assert_eq!(notice.reason, Some(scene_layer));
        let toast = notice.text(spanish, None);
        assert!(toast.starts_with("Comando rechazado: «Entrada 2»"));
        assert!(!toast.contains("layer source"), "{toast}");
    }

    #[test]
    fn catalogue_commands_publish_pending_requests_and_refusal_reasons() {
        let project = ProjectId::new(NonZeroU128::new(1).unwrap());
        let mut client = Client::new(crate::native_client_config(
            Role::Admin,
            "studio-catalogue",
            project,
        ))
        .unwrap();
        client.start_connect().unwrap();
        client.transport_connected().unwrap();
        client
            .accept_handshake(heartbeat_handshake(HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            }))
            .unwrap();
        client.apply_snapshot(heartbeat_snapshot()).unwrap();
        let fresh = WireInputId::new(NonZeroU128::new(9).unwrap());
        let existing = WireInputId::new(NonZeroU128::new(2).unwrap());
        let add = client
            .queue_command(
                CommandPayload::AddInput {
                    input: fresh,
                    name: "Colour Bars 1".to_owned(),
                    source: fm_protocol::LiveInputSource::Bars,
                },
                "catalogue-add",
                Some(4),
                None,
            )
            .unwrap();
        client
            .queue_command(CommandPayload::Cut, "catalogue-cut", Some(4), None)
            .unwrap();
        let remove = client
            .queue_command(
                CommandPayload::RemoveInput { input: existing },
                "catalogue-remove",
                Some(4),
                None,
            )
            .unwrap();
        assert_eq!(
            catalogue_pending_requests(&client),
            [
                CatalogueRequest::Add {
                    input: fresh.to_domain(),
                    name: "Colour Bars 1".to_owned(),
                },
                CatalogueRequest::Remove {
                    input: existing.to_domain(),
                },
            ]
        );
        let rejected = |id: &str, fields: Vec<fm_protocol::FieldIssue>| CommandResult::Rejected {
            id: id.to_owned(),
            code: "conflict".to_owned(),
            message: "input 2 cannot be removed: it is on Program".to_owned(),
            fields,
            current_revision: 4,
            retryable: false,
            reason: None,
        };
        let in_use = rejected(
            &remove.id,
            vec![fm_protocol::FieldIssue {
                field: "input".to_owned(),
                code: "input_in_use".to_owned(),
                message: "input 2 cannot be removed: it is on Program".to_owned(),
            }],
        );
        assert_eq!(
            catalogue_refusal(&client, &remove.id, &in_use),
            Some(CatalogueRefusal {
                command_id: remove.id.clone(),
                request: CatalogueRequest::Remove {
                    input: existing.to_domain(),
                },
                code: "conflict".to_owned(),
                reason: Some("input_in_use".to_owned()),
                message: "input 2 cannot be removed: it is on Program".to_owned(),
                typed_reason: None,
            })
        );
        assert_spanish_scene_layer_refusal(&client, &remove.id);
        // A daemon refusal without a field issue keeps its message as detail.
        let refusal = catalogue_refusal(&client, &add.id, &rejected(&add.id, Vec::new())).unwrap();
        assert_eq!(refusal.reason, None);
        assert!(refusal.message.contains("cannot be removed"));
        // Other commands and accepted results carry no catalogue refusal.
        assert_eq!(
            catalogue_refusal(&client, "unknown", &rejected("unknown", Vec::new())),
            None
        );
        let accepted = CommandResult::Accepted {
            id: add.id.clone(),
            revision: 5,
            scheduled_frame: None,
        };
        assert_eq!(catalogue_refusal(&client, &add.id, &accepted), None);
    }

    #[test]
    fn cue_intents_map_to_cue_list_and_control_payloads() {
        use fm_protocol::{CueListSpec, CueOperation};
        use fm_ui_egui::CueIntent;

        let spec = CueListSpec {
            name: "Show".into(),
            cues: Vec::new(),
        };
        assert_eq!(
            intent_payload(
                StudioIntent::Cue(CueIntent::Set {
                    list: 3,
                    spec: spec.clone(),
                }),
                None
            ),
            Ok(CommandPayload::SetCueList {
                list: 3,
                spec: Box::new(spec),
                position: None,
            })
        );
        assert_eq!(
            intent_payload(StudioIntent::Cue(CueIntent::Remove { list: 3 }), None),
            Ok(CommandPayload::RemoveCueList { list: 3 })
        );
        assert_eq!(
            intent_payload(
                StudioIntent::Cue(CueIntent::Control {
                    list: 3,
                    operation: CueOperation::Go {
                        cue: Some(20),
                        targets: fm_protocol::WireTargetBindings::default()
                    },
                }),
                None
            ),
            Ok(CommandPayload::CueControl {
                list: 3,
                operation: CueOperation::Go {
                    cue: Some(20),
                    targets: fm_protocol::WireTargetBindings::default()
                },
            })
        );
    }

    #[test]
    fn script_intents_map_to_script_payloads() {
        use fm_ui_egui::ScriptIntent;

        assert_eq!(
            intent_payload(
                StudioIntent::Script(ScriptIntent::Set {
                    script: 2,
                    name: "Opening".into(),
                    source: "cut 2".into(),
                }),
                None
            ),
            Ok(CommandPayload::SetScript {
                script: 2,
                spec: Box::new(fm_protocol::ScriptSpec {
                    name: "Opening".into(),
                    source: "cut 2".into(),
                }),
                position: None,
            })
        );
        assert_eq!(
            intent_payload(
                StudioIntent::Script(ScriptIntent::Remove { script: 2 }),
                None
            ),
            Ok(CommandPayload::RemoveScript { script: 2 })
        );
        assert_eq!(
            intent_payload(StudioIntent::Script(ScriptIntent::Run { script: 2 }), None),
            Ok(CommandPayload::RunScript { script: 2 })
        );
    }

    #[test]
    fn playlist_intents_map_to_set_and_control_payloads() {
        use fm_protocol::{PlaylistEntrySpec, PlaylistLoopMode, PlaylistTransitionKind};

        let entries = vec![PlaylistEntrySpec {
            id: 7,
            input: WireInputId::new(NonZeroU128::new(2).unwrap()),
            duration_frames: 250,
            follow_media: false,
            transition: PlaylistTransitionKind::Fade,
            transition_frames: 12,
            stinger_slot: None,
            enabled: true,
        }];
        assert_eq!(
            intent_payload(
                StudioIntent::Playlist(PlaylistIntent::Set {
                    loop_mode: PlaylistLoopMode::All,
                    entries: entries.clone(),
                }),
                None
            ),
            Ok(CommandPayload::SetPlaylist {
                loop_mode: PlaylistLoopMode::All,
                entries
            })
        );
        for (intent, operation) in [
            (
                PlaylistIntent::Start { from: None },
                PlaylistOperation::Start {
                    at: PlaylistStart::Now,
                    from: None,
                },
            ),
            (
                PlaylistIntent::Start { from: Some(7) },
                PlaylistOperation::Start {
                    at: PlaylistStart::Now,
                    from: Some(7),
                },
            ),
            (
                PlaylistIntent::StartAfter {
                    from: None,
                    after_frames: 90,
                },
                PlaylistOperation::Start {
                    at: PlaylistStart::AfterFrames(90),
                    from: None,
                },
            ),
            (PlaylistIntent::Stop, PlaylistOperation::Stop),
            (PlaylistIntent::Pause, PlaylistOperation::Pause),
            (PlaylistIntent::Resume, PlaylistOperation::Resume),
            (PlaylistIntent::Next, PlaylistOperation::Next),
            (PlaylistIntent::Previous, PlaylistOperation::Previous),
            (
                PlaylistIntent::Jump { entry: 7 },
                PlaylistOperation::Jump { entry: 7 },
            ),
        ] {
            assert_eq!(
                intent_payload(StudioIntent::Playlist(intent), None),
                Ok(CommandPayload::PlaylistControl { operation })
            );
        }
    }

    #[test]
    fn recording_intents_map_to_slot_qualified_record_payloads() {
        assert_eq!(
            intent_payload(
                StudioIntent::Recording(RecordingAction::Start(wire_recorder(1))),
                None
            ),
            Ok(CommandPayload::RecordStart {
                recorder: wire_recorder(1)
            })
        );
        assert_eq!(
            intent_payload(
                StudioIntent::Recording(RecordingAction::Stop(wire_recorder(2))),
                None
            ),
            Ok(CommandPayload::RecordStop {
                recorder: wire_recorder(2)
            })
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one table of every mixer intent
    fn mixer_and_fade_to_black_output_intents_map_to_their_payloads() {
        let input = WireInputId::new(NonZeroU128::new(9).unwrap()).to_domain();
        let output = WireOutputId::new(NonZeroU128::new(4).unwrap()).to_domain();
        assert_eq!(
            intent_payload(
                StudioIntent::SetAudioStripLabel {
                    input,
                    label: "Host".to_owned()
                },
                None
            ),
            Ok(CommandPayload::AudioMixer(
                fm_protocol::AudioMixerOperation::SetLabel {
                    input: WireInputId::from_domain(input),
                    label: "Host".to_owned(),
                }
            ))
        );
        assert_eq!(
            intent_payload(
                StudioIntent::SetAudioStripGroup {
                    input,
                    group: Some(2)
                },
                None
            ),
            Ok(CommandPayload::AudioMixer(
                fm_protocol::AudioMixerOperation::SetGroup {
                    input: WireInputId::from_domain(input),
                    group: Some(2),
                }
            ))
        );
        assert_eq!(
            intent_payload(
                StudioIntent::RenameAudioGroup {
                    group: 2,
                    name: "Mics".to_owned()
                },
                None
            ),
            Ok(CommandPayload::AudioMixer(
                fm_protocol::AudioMixerOperation::RenameGroup {
                    group: 2,
                    name: "Mics".to_owned(),
                }
            ))
        );
        assert_eq!(
            intent_payload(
                StudioIntent::SetAudioGroupLevel {
                    group: 2,
                    gain_millidb: -6_000,
                    muted: true
                },
                None
            ),
            Ok(CommandPayload::AudioMixer(
                fm_protocol::AudioMixerOperation::SetGroupLevel {
                    group: 2,
                    gain_millidb: -6_000,
                    muted: true,
                }
            ))
        );
        assert_eq!(
            intent_payload(
                StudioIntent::SetFadeToBlackOutput {
                    output,
                    affected: false
                },
                None
            ),
            Ok(CommandPayload::SetFadeToBlackOutput {
                output: WireOutputId::from_domain(output),
                affected: false,
            })
        );
        assert_eq!(
            intent_payload(
                StudioIntent::SetFadeToBlackOutputDuration {
                    output,
                    duration_frames: Some(45)
                },
                None
            ),
            Ok(CommandPayload::SetFadeToBlackOutputDuration {
                output: WireOutputId::from_domain(output),
                duration_frames: Some(45),
            })
        );
        assert_eq!(
            intent_payload(
                StudioIntent::SetFadeToBlackCurve {
                    curve: fm_protocol::FadeToBlackCurve::Ease
                },
                None
            ),
            Ok(CommandPayload::SetFadeToBlackCurve {
                curve: fm_protocol::FadeToBlackCurve::Ease,
            })
        );
    }

    /// The headphone output device list (Protocol 2.102) is a request, not
    /// a command, and one queued request answers the next.
    #[test]
    fn audio_output_device_requests_are_not_commands_and_coalesce() {
        assert!(intent_payload(StudioIntent::RequestAudioOutputDevices, None).is_err());
        let mut outputs = StudioIntent::RequestAudioOutputDevices;
        assert!(coalesce_adjacent_intent(
            &mut outputs,
            StudioIntent::RequestAudioOutputDevices
        ));
        assert!(!coalesce_adjacent_intent(
            &mut outputs,
            StudioIntent::RequestSystemAudioDevices
        ));
    }

    /// SW-013: clock readings are a request, a control is not a command,
    /// and only two reading requests coalesce.
    #[test]
    fn clock_intents_are_not_commands_and_only_readings_coalesce() {
        assert!(intent_payload(StudioIntent::RequestClocks, None).is_err());
        assert!(intent_payload(StudioIntent::RefreshRecorderTracks, None).is_err());
        assert!(
            intent_payload(
                StudioIntent::SaveRecorderTrackLimits {
                    max_seconds: Some(600),
                    max_bytes: None,
                },
                None,
            )
            .is_err()
        );
        assert!(
            intent_payload(
                StudioIntent::SaveRecorderTrackLoudness {
                    loudness: Some(fm_ui_egui::RecorderTrackLoudnessView {
                        integrated_lufs: -2300,
                        range_lu: 750,
                        max_true_peak_dbtp: -120,
                        max_momentary_lufs: -2250,
                        max_short_term_lufs: -2310,
                    }),
                },
                None,
            )
            .is_err()
        );
        let control = StudioIntent::ClockControl {
            name: "Countdown".to_owned(),
            operation: fm_protocol::ClockControlOperation::Start,
        };
        assert!(intent_payload(control.clone(), None).is_err());
        let mut clocks = StudioIntent::RequestClocks;
        assert!(coalesce_adjacent_intent(
            &mut clocks,
            StudioIntent::RequestClocks
        ));
        assert!(!coalesce_adjacent_intent(&mut clocks, control));
    }

    /// OR-011: the Fullscreen outputs dialog's intents become the
    /// Protocol 2.42 slot commands; an inventory request is no command and
    /// one queued request answers every later one.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn display_output_intents_map_to_slot_commands() {
        let slot = fm_protocol::DisplayOutputSlot::new(2).unwrap();
        let config: fm_protocol::DisplayOutputConfig =
            "display=name:Wall,source=preview,hdr=auto".parse().unwrap();
        assert_eq!(
            intent_payload(
                StudioIntent::SetDisplayOutput {
                    slot,
                    config: Box::new(config.clone()),
                },
                None
            ),
            Ok(CommandPayload::SetDisplayOutput {
                slot,
                config: Box::new(config),
            })
        );
        assert_eq!(
            intent_payload(StudioIntent::ClearDisplayOutput { slot }, None),
            Ok(CommandPayload::ClearDisplayOutput { slot })
        );
        // OR-017: the LiveLAN window's intent is the Protocol 2.57 command,
        // and neither form ever shows a new PIN.
        let live_lan = fm_protocol::LiveLanEntry {
            enabled: true,
            source: fm_protocol::LiveLanSource::Program,
            max_viewers: 4,
            has_pin: false,
        };
        let intent = StudioIntent::SetLiveLan {
            config: live_lan,
            pin: fm_protocol::SecretEdit::Set("482916".into()),
        };
        assert!(!format!("{intent:?}").contains("482916"));
        assert_eq!(
            intent_payload(intent, None),
            Ok(CommandPayload::SetLiveLan {
                config: live_lan,
                pin: fm_protocol::SecretEdit::Set("482916".into()),
            })
        );
        // OR-012: every Replay panel key is its replay command as is.
        for operation in [
            fm_protocol::ReplayOperation::CaptureLast { seconds: 10 },
            fm_protocol::ReplayOperation::Play {
                input: fm_protocol::WireInputId::new(core::num::NonZeroU128::new(9).unwrap()),
                speed: fm_protocol::ReplaySpeed::Half,
            },
            fm_protocol::ReplayOperation::Configure(Box::default()),
        ] {
            assert_eq!(
                intent_payload(StudioIntent::Replay(operation.clone()), None),
                Ok(CommandPayload::Replay(operation))
            );
        }
        // OR-013: every Reel panel key is its reel command as is.
        let reel = fm_protocol::ReelSpec {
            id: 2,
            name: "Reel 2".into(),
            clips: vec![fm_protocol::ReelClip {
                event: 1,
                angle: fm_types::InputId::new(core::num::NonZeroU128::new(3).unwrap()),
                trim_in_frames: 0,
                trim_out_frames: 0,
                speed_percent: 100,
                reverse: false,
                dissolve_frames: 0,
            }],
            music: None,
        };
        for operation in [
            fm_protocol::ReelOperation::Set(Box::new(reel)),
            fm_protocol::ReelOperation::Delete { reel: 2 },
            fm_protocol::ReelOperation::Export {
                job: 1,
                reel: 2,
                destination: "/srv/exports/reel-2.mp4".into(),
            },
            fm_protocol::ReelOperation::CancelExport { job: 1 },
            fm_protocol::ReelOperation::ForgetExport { job: 1 },
        ] {
            assert_eq!(
                intent_payload(StudioIntent::Reel(operation.clone()), None),
                Ok(CommandPayload::Reel(operation))
            );
        }
        assert!(intent_payload(StudioIntent::RequestDisplayInventory, None).is_err());
        assert!(intent_payload(StudioIntent::RequestCaptureDevices, None).is_err());
        assert!(intent_payload(StudioIntent::RequestSystemAudioDevices, None).is_err());
        let status = || StudioIntent::WebAccess(fm_protocol::WebAccessAction::Status);
        assert!(intent_payload(status(), None).is_err());
        let mut polls = status();
        assert!(coalesce_adjacent_intent(&mut polls, status()));
        assert!(!coalesce_adjacent_intent(
            &mut polls,
            StudioIntent::WebAccess(fm_protocol::WebAccessAction::CancelPairing)
        ));
        assert!(intent_payload(StudioIntent::RequestScreenCaptureTargets, None).is_err());
        assert!(
            intent_payload(
                StudioIntent::PickScreenCapture {
                    input: fm_types::InputId::new(std::num::NonZeroU128::new(4).unwrap())
                },
                None
            )
            .is_err()
        );
        let mut targets = StudioIntent::RequestScreenCaptureTargets;
        assert!(coalesce_adjacent_intent(
            &mut targets,
            StudioIntent::RequestScreenCaptureTargets
        ));
        let mut system_audio = StudioIntent::RequestSystemAudioDevices;
        assert!(coalesce_adjacent_intent(
            &mut system_audio,
            StudioIntent::RequestSystemAudioDevices
        ));
        assert!(!coalesce_adjacent_intent(
            &mut system_audio,
            StudioIntent::RequestCaptureDevices
        ));
        let mut capture = StudioIntent::RequestCaptureDevices;
        assert!(coalesce_adjacent_intent(
            &mut capture,
            StudioIntent::RequestCaptureDevices
        ));
        assert!(!coalesce_adjacent_intent(
            &mut capture,
            StudioIntent::RequestDisplayInventory
        ));
        let mut queued = StudioIntent::RequestDisplayInventory;
        assert!(coalesce_adjacent_intent(
            &mut queued,
            StudioIntent::RequestDisplayInventory
        ));
        assert!(!coalesce_adjacent_intent(
            &mut queued,
            StudioIntent::ClearDisplayOutput { slot }
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one table of intent mappings
    fn stream_intents_map_to_target_payloads_from_the_confirmed_roster() {
        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(
                project,
                heartbeat_snapshot(),
            ))
            .unwrap();
        let view = model.view().unwrap();
        assert_eq!(
            intent_payload(
                StudioIntent::Stream(StreamAction::Start(stream_target_40())),
                Some(&view)
            ),
            Ok(CommandPayload::StreamStart {
                target: stream_target_40()
            })
        );
        assert_eq!(
            intent_payload(
                StudioIntent::Stream(StreamAction::Stop(stream_target_40())),
                Some(&view)
            ),
            Ok(CommandPayload::StreamStop {
                target: stream_target_40()
            })
        );
        let missing = WireStreamTargetId::new(NonZeroU128::new(41).unwrap());
        assert_eq!(
            intent_payload(
                StudioIntent::Stream(StreamAction::Start(missing)),
                Some(&view)
            ),
            Err("Stream target no longer exists".to_owned())
        );
        assert!(
            intent_payload(
                StudioIntent::Stream(StreamAction::Start(stream_target_40())),
                None
            )
            .is_err()
        );
        assert_eq!(
            intent_payload(
                StudioIntent::Stream(StreamAction::Retry(stream_target_40())),
                Some(&view)
            ),
            Ok(CommandPayload::StreamRetry {
                target: stream_target_40()
            })
        );
        assert_eq!(
            intent_payload(
                StudioIntent::StreamGroup(StreamGroupAction::StartAll),
                Some(&view)
            ),
            Ok(CommandPayload::StreamStartAll)
        );
        assert_eq!(
            intent_payload(
                StudioIntent::StreamGroup(StreamGroupAction::StopAll),
                Some(&view)
            ),
            Ok(CommandPayload::StreamStopAll)
        );
        assert_eq!(
            intent_payload(
                StudioIntent::RemoveStreamTarget {
                    target: stream_target_40()
                },
                Some(&view)
            ),
            Ok(CommandPayload::RemoveStreamTarget {
                target: stream_target_40()
            })
        );
        assert!(
            intent_payload(
                StudioIntent::RemoveStreamTarget { target: missing },
                Some(&view)
            )
            .is_err()
        );
        // A destination whose output is gone is reported, not sent.
        let config = fm_protocol::StreamTargetConfig {
            name: "New".to_owned(),
            protocol: fm_protocol::StreamTargetProtocol::Rtmp,
            endpoint: "ingest.example/live".to_owned(),
            backup_endpoint: None,
            output: fm_protocol::WireOutputId::new(NonZeroU128::new(99).unwrap()),
            reconcile_on_startup: false,
            video_bitrate_kbps: 6_000,
            reconnect: fm_protocol::StreamReconnect::DEFAULT,
            srt_latency_ms: None,
        };
        assert_eq!(
            intent_payload(
                StudioIntent::SetStreamTarget {
                    target: missing,
                    config: Box::new(config.clone()),
                    stream_key: fm_protocol::SecretEdit::Set("k".to_owned()),
                    srt_passphrase: fm_protocol::SecretEdit::Keep,
                },
                Some(&view)
            ),
            Err("Stream target output no longer exists".to_owned())
        );
        let mut with_output = view.clone();
        with_output.outputs.push(fm_ui_model::OutputStatus {
            output: config.output.to_domain(),
            name: "Program".to_owned(),
            aux_bus: None,
            mix_minus: None,
        });
        assert_eq!(
            intent_payload(
                StudioIntent::SetStreamTarget {
                    target: missing,
                    config: Box::new(config.clone()),
                    stream_key: fm_protocol::SecretEdit::Keep,
                    srt_passphrase: fm_protocol::SecretEdit::Keep,
                },
                Some(&with_output)
            ),
            Ok(CommandPayload::SetStreamTarget {
                target: missing,
                config: Box::new(config),
                stream_key: fm_protocol::SecretEdit::Keep,
                srt_passphrase: fm_protocol::SecretEdit::Keep,
                position: None,
            })
        );
    }

    #[test]
    fn stinger_intents_keep_confirmed_settings_or_use_studio_defaults() {
        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let mut snapshot = heartbeat_snapshot();
        let first = snapshot.inputs[0].input;
        let second = WireInputId::new(NonZeroU128::new(3).unwrap());
        snapshot.inputs.push(InputStatus {
            input: second,
            name: "clip".into(),
            lifecycle: fm_protocol::InputLifecycleStatus::default(),
        });
        snapshot.input_audio_strips.push(InputAudioStripStatus {
            input: second,
            ..snapshot.input_audio_strips[0]
        });
        let slot = |number| fm_protocol::WireStingerSlotId::new(number).unwrap();
        snapshot.stingers = vec![fm_protocol::StingerStatus {
            slot: slot(2),
            media_input: first,
            preload: false,
            cut_point_frames: 12,
            audio_policy: StingerAudioPolicy::Muted,
            missing_media_fallback: StingerMissingMediaFallback::KeepProgram,
            readiness: fm_protocol::StingerReadiness::NotRequested,
        }];
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(project, snapshot))
            .unwrap();
        let view = model.view().unwrap();
        let assign = |number, media: WireInputId| StudioIntent::AssignStingerMedia {
            slot: slot(number),
            media_input: media.to_domain(),
            default_cut_point_frames: 15,
        };
        // A configured slot changes only its media.
        assert_eq!(
            intent_payload(assign(2, second), Some(&view)),
            Ok(CommandPayload::ConfigureStinger {
                slot: slot(2),
                media_input: second,
                preload: false,
                cut_point_frames: 12,
                audio_policy: StingerAudioPolicy::Muted,
                missing_media_fallback: StingerMissingMediaFallback::KeepProgram,
            })
        );
        // An unconfigured slot gets the Studio defaults.
        assert_eq!(
            intent_payload(assign(5, second), Some(&view)),
            Ok(CommandPayload::ConfigureStinger {
                slot: slot(5),
                media_input: second,
                preload: true,
                cut_point_frames: 15,
                audio_policy: StingerAudioPolicy::MixWithProgram,
                missing_media_fallback: StingerMissingMediaFallback::Cut,
            })
        );
        let gone = WireInputId::new(NonZeroU128::new(99).unwrap());
        assert!(intent_payload(assign(1, gone), Some(&view)).is_err());
        assert!(intent_payload(assign(1, second), None).is_err());
        assert_eq!(
            intent_payload(StudioIntent::RemoveStinger { slot: slot(2) }, Some(&view)),
            Ok(CommandPayload::RemoveStinger { slot: slot(2) })
        );
        assert_eq!(
            intent_payload(StudioIntent::RemoveStinger { slot: slot(3) }, Some(&view)),
            Err("Stinger slot 3 is not configured".to_owned())
        );
    }

    fn apply_overlay_change(
        model: &mut ClientModel,
        view: &ClientView,
        change: impl FnOnce(&mut fm_ui_model::OverlayStatus),
    ) {
        let mut overlays = view.desired_overlays.clone();
        change(&mut overlays[0]);
        let mut cursor = view.cursor.clone();
        cursor.revision = cursor.revision.checked_next().unwrap();
        model
            .apply_event(DurableProjectEvent {
                edit_history: fm_protocol::EditHistoryStatus::EMPTY,
                cursor,
                change: DurableChange::DesiredSwitcher {
                    selection: view.switcher.desired,
                    manual_transition: view.switcher.desired_manual_transition,
                    fade_to_black: view.switcher.desired_fade_to_black,
                    overlays,
                    input_audio_strips: view.input_audio_strips.clone(),
                },
            })
            .unwrap();
    }

    fn assert_overlay_payload(view: &ClientView, intent: StudioIntent, expected: CommandPayload) {
        assert_eq!(intent_payload(intent, Some(view)), Ok(expected));
    }

    #[test]
    fn transitions_by_kind_and_favourite_assignments_map_to_their_commands() {
        use fm_protocol::{AutoTransitionKind, TransitionFavoriteEffect, TransitionFavoriteStatus};
        for kind in AutoTransitionKind::ALL {
            assert_eq!(
                intent_payload(
                    StudioIntent::Transition {
                        kind,
                        duration_frames: 24,
                    },
                    None,
                ),
                Ok(CommandPayload::Transition {
                    kind,
                    duration_frames: 24,
                })
            );
        }
        let favorite = TransitionFavoriteStatus {
            effect: TransitionFavoriteEffect::Stinger(WireStingerSlotId::new(2).unwrap()),
            duration_frames: 45,
        };
        assert_eq!(
            intent_payload(
                StudioIntent::AssignTransitionFavorite { slot: 4, favorite },
                None,
            ),
            Ok(CommandPayload::SetTransitionFavorite { slot: 4, favorite })
        );
    }

    /// A stopped OSC listener shows, ahead of the error and drop counts.
    #[test]
    fn osc_notice_shows_a_stopped_listener() {
        let quiet = OscCounters::default();
        assert_eq!(super::osc_notice(quiet, 0, true), None);
        assert_eq!(
            super::osc_notice(quiet, 0, false).as_deref(),
            Some("OSC listener stopped")
        );
        let failed = OscCounters {
            failed: 3,
            malformed: 1,
            ..OscCounters::default()
        };
        assert_eq!(
            super::osc_notice(failed, 0, true).as_deref(),
            Some("OSC receive errors=3 (retrying)")
        );
        assert_eq!(
            super::osc_notice(failed, 0, false).as_deref(),
            Some("OSC listener stopped")
        );
        assert_eq!(
            super::osc_notice(
                OscCounters {
                    overflow: 2,
                    ..quiet
                },
                1,
                true
            )
            .as_deref(),
            Some("OSC malformed=0 rejected=1 overflow=2")
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn osc_ingress_obeys_limits_gates_and_worker_order() {
        let address = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let repaint = egui::Context::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&wakes);
        repaint.set_request_repaint_callback(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        let receiver = OscReceiver::bind(address, repaint.clone()).unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let queued = [
            "/freemix/switcher/preview/1",
            "/freemix/switcher/cut",
            "/freemix/switcher/fade",
            "/freemix/switcher/preview/1",
            "/freemix/switcher/cut",
            "/freemix/switcher/fade",
            "/freemix/switcher/preview/1",
            "/freemix/switcher/cut",
        ]
        .iter()
        .flat_map(|address| [*address, *address])
        .collect::<Vec<_>>();
        for address in queued.iter().chain(std::iter::once(&queued[0])) {
            sender
                .send_to(&osc_message(address), receiver.local_addr())
                .unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        while receiver.counters().overflow == 0 && Instant::now() < deadline {
            sleep(Duration::from_millis(5));
        }
        assert_eq!(receiver.counters().overflow, 1);

        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(
                project,
                heartbeat_snapshot(),
            ))
            .unwrap();
        let view = model.view().unwrap();
        let ready = StudioUiState::new(StudioConnectionStatus::Ready)
            .with_view(view.clone())
            .with_switcher_permissions(true, true);
        assert_eq!(
            external_intent(&ready, ExternalStudioAction::SelectPreview(1), 42, 84),
            Some(StudioIntent::SelectPreview(view.inputs[0]))
        );
        assert_eq!(
            external_intent(
                &ready,
                ExternalStudioAction::FadeToBlack { active: true },
                42,
                84
            ),
            Some(StudioIntent::FadeToBlack {
                active: true,
                duration_frames: 84
            })
        );
        let mut black = ready.clone();
        black
            .view
            .as_mut()
            .unwrap()
            .switcher
            .desired_fade_to_black
            .target_active = true;
        assert_eq!(
            external_intent(
                &black,
                ExternalStudioAction::FadeToBlack { active: false },
                42,
                84
            ),
            Some(StudioIntent::FadeToBlack {
                active: false,
                duration_frames: 84
            })
        );
        assert_eq!(
            external_intent(&ready, ExternalStudioAction::Fade, 42, 84),
            Some(StudioIntent::Fade {
                duration_frames: 42
            })
        );
        for (action, intent) in [
            (
                ExternalStudioAction::AlphaFade,
                StudioIntent::AlphaFade {
                    duration_frames: 42,
                },
            ),
            (
                ExternalStudioAction::Slide,
                StudioIntent::Slide {
                    duration_frames: 42,
                },
            ),
            (
                ExternalStudioAction::Zoom,
                StudioIntent::Zoom {
                    duration_frames: 42,
                },
            ),
            (
                ExternalStudioAction::Wipe,
                StudioIntent::Wipe {
                    duration_frames: 42,
                },
            ),
        ] {
            assert_eq!(external_intent(&ready, action, 42, 84), Some(intent));
        }
        let mut manual = ready.clone();
        let active_manual_transition = fm_ui_model::ActiveManualTransition {
            kind: fm_protocol::ManualTransitionKind::Fade,
            from: view.switcher.desired.preview,
            to: view.switcher.desired.program,
            interval_start: ManualTransitionPosition::START,
            position: ManualTransitionPosition::START,
        };
        manual
            .view
            .as_mut()
            .unwrap()
            .switcher
            .desired_manual_transition =
            fm_ui_model::ManualTransitionStatus::Active(active_manual_transition);
        assert!(
            external_intent(&ready, ExternalStudioAction::CommitManualTransition, 42, 84).is_none()
        );
        let manual_ready = manual.clone();
        let manual_denied = manual.clone().with_switcher_permissions(true, false);
        assert!(
            external_intent(
                &manual_denied,
                ExternalStudioAction::CancelManualTransition,
                42,
                84
            )
            .is_none()
        );
        assert!(external_intent(&manual, ExternalStudioAction::Cut, 42, 84).is_none());
        manual
            .view
            .as_mut()
            .unwrap()
            .switcher
            .desired_manual_transition = fm_ui_model::ManualTransitionStatus::Inactive;
        manual
            .view
            .as_mut()
            .unwrap()
            .switcher
            .realized_manual_transition =
            fm_ui_model::ManualTransitionStatus::Active(fm_ui_model::ActiveManualTransition {
                kind: fm_protocol::ManualTransitionKind::Fade,
                from: view.switcher.realized.preview,
                to: view.switcher.realized.program,
                interval_start: ManualTransitionPosition::START,
                position: ManualTransitionPosition::START,
            });
        assert!(external_intent(&manual, ExternalStudioAction::Cut, 42, 84).is_none());
        let denied = StudioUiState::new(StudioConnectionStatus::Synchronizing)
            .with_view(view.clone())
            .with_switcher_permissions(true, true);
        assert!(external_intent(&denied, ExternalStudioAction::Cut, 42, 84).is_none());

        let (tx, rx) = sync_channel(REQUEST_CAPACITY);
        let mut app = StudioApp {
            shell: StudioShell::default(),
            state: ready,
            requests: Some(tx),
            pending_intents: PendingIntents::new(),
            updates: None,
            worker: None,
            shutdown_sent: false,
            osc: Some(receiver),
            midi: None,
            hid: None,
            midi_output: crate::midi::MidiOutput::start(),
            sent_midi_feedback: Vec::new(),
            omt: crate::omt::OmtDiscovery::disabled(),
            sent_omt_sources: Vec::new(),
            osc_rejected: 0,
            osc_notice: None,
            preferences: PreferenceStore::new(
                None,
                SavedPreferences::default(),
                fm_ui_model::i18n::Locale::ENGLISH,
                fm_ui_egui::ConsoleLayout::default(),
                fm_ui_egui::Appearance::default(),
            ),
            preferences_notice: None,
            screens_checked: None,
            project_bundle: None,
        };
        app.shell.set_transition_duration_frames(42);
        app.shell.set_fade_to_black_duration_frames(84);
        // Each queued action woke the UI; a drain that leaves actions queued
        // asks for the frame that drains the rest.
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        // The frames that answer those wakes run; the drain needs another.
        for _ in 0..4 {
            let _ = repaint.run_ui(egui::RawInput::default(), |_| {});
        }
        assert!(!repaint.has_requested_repaint());
        app.drain_osc();
        assert_eq!(app.pending_intents.intents.len(), 0);
        assert!(repaint.has_requested_repaint(), "no frame for the rest");
        app.drain_osc();
        let order = rx
            .try_iter()
            .map(|request| match request {
                WorkerRequest::Intent(intent) => intent,
                WorkerRequest::Shutdown => panic!("unexpected shutdown"),
            })
            .collect::<Vec<_>>();
        let expected = [
            StudioIntent::SelectPreview(view.inputs[0]),
            StudioIntent::SelectPreview(view.inputs[0]),
            StudioIntent::Cut,
            StudioIntent::Cut,
            StudioIntent::Fade {
                duration_frames: 42,
            },
            StudioIntent::Fade {
                duration_frames: 42,
            },
            StudioIntent::SelectPreview(view.inputs[0]),
            StudioIntent::SelectPreview(view.inputs[0]),
            StudioIntent::Cut,
            StudioIntent::Cut,
            StudioIntent::Fade {
                duration_frames: 42,
            },
            StudioIntent::Fade {
                duration_frames: 42,
            },
            StudioIntent::SelectPreview(view.inputs[0]),
            StudioIntent::SelectPreview(view.inputs[0]),
            StudioIntent::Cut,
            StudioIntent::Cut,
        ];
        assert_eq!(order, expected);

        app.state = manual_ready;
        let osc_address = app.osc.as_ref().unwrap().local_addr();
        for address in [
            "/freemix/switcher/manual/commit",
            "/freemix/switcher/manual/cancel",
        ] {
            sender.send_to(&osc_message(address), osc_address).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut manual_order = Vec::new();
        while manual_order.len() < 2 && Instant::now() < deadline {
            app.drain_osc();
            manual_order.extend(rx.try_iter().map(|request| match request {
                WorkerRequest::Intent(intent) => intent,
                WorkerRequest::Shutdown => panic!("unexpected shutdown"),
            }));
            if manual_order.len() < 2 {
                sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(
            manual_order,
            [
                StudioIntent::CommitManualTransition,
                StudioIntent::CancelManualTransition,
            ]
        );
    }

    fn osc_message(address: &str) -> Vec<u8> {
        let mut message = Vec::new();
        for value in [address, ","] {
            message.extend_from_slice(value.as_bytes());
            message.push(0);
            while !message.len().is_multiple_of(4) {
                message.push(0);
            }
        }
        message
    }

    #[test]
    fn fade_to_black_shortcut_resolves_each_press_from_latest_confirmed_desired_target() {
        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(
                project,
                heartbeat_snapshot(),
            ))
            .unwrap();
        let confirmed = model.view().unwrap();
        let intent = StudioIntent::ToggleFadeToBlack {
            duration_frames: 84,
        };
        let assert_target = |view: &ClientView, active| {
            assert_eq!(
                intent_payload(intent.clone(), Some(view)),
                Ok(CommandPayload::FadeToBlack {
                    active,
                    duration_frames: 84,
                })
            );
        };
        assert_target(&confirmed, true);

        let mut cursor = confirmed.cursor.clone();
        cursor.revision = cursor.revision.checked_next().unwrap();
        model
            .apply_event(DurableProjectEvent {
                edit_history: fm_protocol::EditHistoryStatus::EMPTY,
                cursor,
                change: DurableChange::DesiredSwitcher {
                    selection: confirmed.switcher.desired,
                    manual_transition: confirmed.switcher.desired_manual_transition,
                    fade_to_black: FadeToBlackState {
                        target_active: true,
                        position: FadeToBlackPosition::LIVE,
                    },
                    overlays: confirmed.desired_overlays.clone(),
                    input_audio_strips: confirmed.input_audio_strips.clone(),
                },
            })
            .unwrap();
        let confirmed = model.view().unwrap();
        assert_target(&confirmed, false);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn queued_overlay_actions_resolve_from_the_latest_confirmed_channel() {
        let project = ProjectId::new(NonZeroU128::new(7).unwrap());
        let output = WireOutputId::new(NonZeroU128::new(9).unwrap());
        let mut snapshot = heartbeat_snapshot();
        snapshot.outputs = vec![OutputStatus {
            output,
            name: "Program".into(),
            aux_bus: None,
            mix_minus: None,
        }];
        let channel = snapshot.desired_overlays[0].channel;
        let mut model = ClientModel::new(project);
        model
            .install_snapshot(ProjectSnapshot::from_protocol(project, snapshot))
            .unwrap();
        let confirmed = model.view().unwrap();
        let preview = confirmed.switcher.desired.preview;
        apply_overlay_change(&mut model, &confirmed, |overlay| {
            overlay.active = true;
            overlay.source = Some(preview);
        });
        let confirmed = model.view().unwrap();
        assert_overlay_payload(
            &confirmed,
            StudioIntent::UpdateOverlay {
                channel,
                source: confirmed.switcher.desired.preview,
            },
            CommandPayload::UpdateOverlay {
                channel,
                source: WireInputId::from_domain(confirmed.switcher.desired.preview),
            },
        );
        assert_overlay_payload(
            &confirmed,
            StudioIntent::CycleOverlayTransition {
                channel,
                duration_frames: 42,
            },
            CommandPayload::ConfigureOverlayTransition {
                channel,
                transition: OverlayTransitionKind::Fade,
                duration_frames: 42,
            },
        );
        assert_overlay_payload(
            &confirmed,
            StudioIntent::ToggleOverlayOutput {
                channel,
                output: output.to_domain(),
            },
            CommandPayload::SetOverlayOutputInclusion {
                channel,
                output,
                included: true,
            },
        );
        apply_overlay_change(&mut model, &confirmed, |overlay| {
            overlay.transition = OverlayTransitionKind::Fade;
            overlay.included_outputs.push(output.to_domain());
        });
        let confirmed = model.view().unwrap();
        assert_overlay_payload(
            &confirmed,
            StudioIntent::CycleOverlayTransition {
                channel,
                duration_frames: 42,
            },
            CommandPayload::ConfigureOverlayTransition {
                channel,
                transition: OverlayTransitionKind::Wipe,
                duration_frames: 42,
            },
        );
        assert_overlay_payload(
            &confirmed,
            StudioIntent::SetOverlayTransition {
                channel,
                transition: OverlayTransitionKind::Cube,
                duration_frames: 42,
            },
            CommandPayload::ConfigureOverlayTransition {
                channel,
                transition: OverlayTransitionKind::Cube,
                duration_frames: 42,
            },
        );
        assert_overlay_payload(
            &confirmed,
            StudioIntent::ToggleOverlayOutput {
                channel,
                output: output.to_domain(),
            },
            CommandPayload::SetOverlayOutputInclusion {
                channel,
                output,
                included: false,
            },
        );
        apply_overlay_change(&mut model, &confirmed, |overlay| {
            overlay.transition = OverlayTransitionKind::Cut;
        });
        let confirmed = model.view().unwrap();
        assert_overlay_payload(
            &confirmed,
            StudioIntent::CycleOverlayPosition { channel },
            CommandPayload::ConfigureOverlayAppearance {
                channel,
                position: OverlayPositionPreset::TopLeft,
                border: OverlayBorderPreset::None,
            },
        );
        apply_overlay_change(&mut model, &confirmed, |overlay| {
            overlay.position = OverlayPositionPreset::TopLeft;
        });
        let confirmed = model.view().unwrap();
        assert_overlay_payload(
            &confirmed,
            StudioIntent::CycleOverlayPosition { channel },
            CommandPayload::ConfigureOverlayAppearance {
                channel,
                position: OverlayPositionPreset::TopRight,
                border: OverlayBorderPreset::None,
            },
        );
        apply_overlay_change(&mut model, &confirmed, |overlay| {
            overlay.position = OverlayPositionPreset::TopRight;
        });
        let confirmed = model.view().unwrap();
        assert_overlay_payload(
            &confirmed,
            StudioIntent::CycleOverlayBorder { channel },
            CommandPayload::ConfigureOverlayAppearance {
                channel,
                position: OverlayPositionPreset::TopRight,
                border: OverlayBorderPreset::ThinWhite,
            },
        );
        apply_overlay_change(&mut model, &confirmed, |overlay| {
            overlay.border = OverlayBorderPreset::ThinWhite;
        });
        let confirmed = model.view().unwrap();
        assert_overlay_payload(
            &confirmed,
            StudioIntent::CycleOverlayBorder { channel },
            CommandPayload::ConfigureOverlayAppearance {
                channel,
                position: OverlayPositionPreset::TopRight,
                border: OverlayBorderPreset::ThickWhite,
            },
        );
    }

    mod titles {
        use fm_protocol::{
            TitleFieldStatus, TitleFieldValue, TitleStateMessage, TitleSummary,
            WireOverlayChannelId, WireTitleFieldId,
        };
        use fm_ui_model::title_editor::{
            TitleCommand, TitleCommandBody, TitleReply, TitleSnapshot,
        };

        use super::*;

        const TITLE_INPUT: u128 = 3;

        fn title_input() -> WireInputId {
            WireInputId::new(NonZeroU128::new(TITLE_INPUT).unwrap())
        }

        fn title_field() -> WireTitleFieldId {
            WireTitleFieldId::new(NonZeroU128::new(1).unwrap())
        }

        /// The heartbeat show plus title input 3 (one text field).
        fn title_snapshot() -> SnapshotMessage {
            let mut snapshot = heartbeat_snapshot();
            snapshot.inputs.push(InputStatus {
                input: title_input(),
                name: "Lower third".into(),
                lifecycle: fm_protocol::InputLifecycleStatus::default(),
            });
            let mut strip = snapshot.input_audio_strips[0];
            strip.input = title_input();
            snapshot.input_audio_strips.push(strip);
            snapshot.titles = vec![TitleSummary {
                input: title_input(),
                field_revision: 0,
            }];
            snapshot
        }

        fn title_state() -> TitleStateMessage {
            TitleStateMessage {
                revision: title_snapshot().revision,
                input: title_input(),
                name: "Lower third".into(),
                field_revision: 0,
                phase: fm_protocol::TitlePhase::Idle,
                phase_frame: 0,
                phase_frames: 0,
                timeline: None,
                fields: vec![TitleFieldStatus {
                    field: title_field(),
                    name: "Name".into(),
                    value: TitleFieldValue::Text("Ana".into()),
                    exposed: true,
                    revision: 0,
                }],
            }
        }

        /// Element 1 fades in over `in_frames` (Out phase 10 frames).
        fn title_clip(in_frames: u32) -> fm_protocol::WireTitleClip {
            use fm_animation::{
                Easing, Keyframe, Phase, Property, Timebase, Track, TrackKey, Value,
            };
            let element = fm_protocol::WireTitleElementId::new(NonZeroU128::new(1).unwrap());
            fm_protocol::WireTitleClip::from_tracks(
                Timebase::new(fm_types::FrameRate::new(25, 1).unwrap()),
                in_frames,
                10,
                vec![Track::new(
                    TrackKey::new(element, Phase::In, Property::Opacity),
                    vec![
                        Keyframe::new(0, Value::Scalar(0), Easing::Linear),
                        Keyframe::new(in_frames, Value::Scalar(255), Easing::Linear),
                    ],
                )],
            )
            .unwrap()
        }

        /// The title's animation at the snapshot: animation revision 2.
        fn title_animation_state() -> fm_protocol::TitleAnimationStateMessage {
            fm_protocol::TitleAnimationStateMessage {
                revision: title_snapshot().revision,
                input: title_input(),
                animation_revision: 2,
                clip: Box::new(title_clip(10)),
            }
        }

        /// The title's layout at the snapshot (Protocol 2.30): element 1,
        /// the animated bar, and element 2, the name, which does not move.
        fn title_layout_state() -> fm_protocol::TitleLayoutStateMessage {
            let element = |id: u128, name: &str, kind, (x, y), (width, height)| {
                fm_protocol::WireTitleElementOutline {
                    id: fm_protocol::WireTitleElementId::new(NonZeroU128::new(id).unwrap()),
                    name: name.into(),
                    kind,
                    x,
                    y,
                    width,
                    height,
                    opacity: 255,
                    fill: fm_animation::Rgba::new(20, 90, 200, 255),
                    visible: true,
                }
            };
            fm_protocol::TitleLayoutStateMessage {
                revision: title_snapshot().revision,
                input: title_input(),
                layout: Box::new(fm_protocol::WireTitleLayout {
                    width: 1_920,
                    height: 1_080,
                    elements: vec![
                        element(
                            1,
                            "Bar",
                            fm_protocol::WireTitleElementKind::Rectangle,
                            (120, 840),
                            (900, 140),
                        ),
                        element(
                            2,
                            "Name",
                            fm_protocol::WireTitleElementKind::Text,
                            (160, 860),
                            (700, 60),
                        ),
                    ],
                }),
            }
        }

        fn command(request: u64, body: TitleCommandBody) -> TitleCommand {
            TitleCommand {
                request,
                title: title_input().to_domain(),
                body,
            }
        }

        fn take(request: u64, channel: u8) -> TitleCommand {
            command(
                request,
                TitleCommandBody::Take {
                    channel,
                    base_revision: 0,
                    fields: Vec::new(),
                },
            )
        }

        fn taken_event(revision: u64) -> EventMessage {
            let mut overlays = OverlayStatus::empty_channels();
            overlays[0].source = Some(title_input());
            overlays[0].active = true;
            overlays[0].opacity = 255;
            EventMessage {
                payload: EventPayload::TitleChanged {
                    input: title_input(),
                    field_revision: 0,
                    fields: vec![fm_protocol::TitleFieldUpdate {
                        field: title_field(),
                        value: TitleFieldValue::Text("Ana".into()),
                    }],
                    overlays,
                },
                ..command_event(revision)
            }
        }

        #[test]
        fn title_intents_encode_their_protocol_payloads() {
            let wire = title_input();
            assert_eq!(
                intent_payload(StudioIntent::Title(take(1, 3)), None),
                Ok(CommandPayload::TakeTitle {
                    input: wire,
                    channel: WireOverlayChannelId::new(3).unwrap(),
                    base_revision: 0,
                    fields: Vec::new(),
                })
            );
            assert_eq!(
                intent_payload(
                    StudioIntent::Title(command(2, TitleCommandBody::OffAir)),
                    None
                ),
                Ok(CommandPayload::TitleOffAir { input: wire })
            );
            let save = command(
                3,
                TitleCommandBody::Save {
                    base_revision: 4,
                    fields: vec![(title_field(), TitleFieldValue::Text("Bea".into()))],
                },
            );
            assert!(matches!(
                intent_payload(StudioIntent::Title(save), None),
                Ok(CommandPayload::SetTitleFields {
                    base_revision: 4,
                    require: fm_protocol::TitleAirRequirement::OffAir,
                    ..
                })
            ));
            let refused = intent_payload(StudioIntent::Title(take(4, 0)), None).unwrap_err();
            assert!(refused.contains("overlay channel 0"), "{refused}");
            assert_eq!(StudioIntent::Title(take(9, 1)).title_request(), Some(9));
            assert_eq!(StudioIntent::Cut.title_request(), None);
            // GX-006: the Web checkbox of a template field.
            assert_eq!(
                intent_payload(
                    StudioIntent::SetTitleFieldExposure {
                        input: wire.to_domain(),
                        field: title_field(),
                        exposed: false,
                    },
                    None
                ),
                Ok(CommandPayload::SetTitleFieldExposure {
                    input: wire,
                    field: title_field(),
                    exposed: false,
                })
            );
        }

        #[test]
        fn title_updates_survive_the_latest_state_mailbox_in_order() {
            let (publisher, updates) = state_mailbox(egui::Context::default());
            let mut first = StudioUiState::new(StudioConnectionStatus::Ready);
            first.title_updates = vec![TitleUpdate::Abandoned { request: 1 }];
            let mut second = StudioUiState::new(StudioConnectionStatus::Backoff);
            second.title_updates = vec![TitleUpdate::Abandoned { request: 2 }];
            assert!(publisher.publish(first));
            assert!(publisher.publish(second));
            assert!(publisher.publish(StudioUiState::new(StudioConnectionStatus::Backoff)));
            let latest = updates.try_recv().unwrap();
            assert_eq!(latest.connection_status, StudioConnectionStatus::Backoff);
            assert_eq!(
                latest.title_updates,
                [
                    TitleUpdate::Abandoned { request: 1 },
                    TitleUpdate::Abandoned { request: 2 }
                ]
            );
            // Taken once: the next state starts empty.
            assert!(publisher.publish(StudioUiState::new(StudioConnectionStatus::Ready)));
            assert_eq!(updates.try_recv().unwrap().title_updates, Vec::new());
        }

        #[test]
        fn title_intents_are_never_dropped_and_report_lost_requests() {
            let mut pending = PendingIntents::new();
            pending.push(StudioIntent::Cut).unwrap();
            pending.push(StudioIntent::Title(take(5, 1))).unwrap();
            pending
                .push(StudioIntent::Title(command(6, TitleCommandBody::OffAir)))
                .unwrap();
            assert_eq!(pending.clear(), [5, 6]);

            let (sender, receiver) = sync_channel(1);
            for _ in 0..=DEFERRED_INTENT_CAPACITY {
                sender
                    .try_send(WorkerRequest::Intent(StudioIntent::Cut))
                    .unwrap_or(());
                let _ = receiver.try_recv();
            }
            // A full deferred FIFO rejects other intents but keeps titles.
            let mut deferred: VecDeque<StudioIntent> =
                std::iter::repeat_n(StudioIntent::Cut, DEFERRED_INTENT_CAPACITY).collect();
            let mut rejected = 0;
            sender
                .try_send(WorkerRequest::Intent(StudioIntent::Wipe {
                    duration_frames: 1,
                }))
                .unwrap();
            assert!(!cancellation_requested(
                &receiver,
                &mut deferred,
                &mut rejected
            ));
            assert_eq!(rejected, 1);
            sender
                .try_send(WorkerRequest::Intent(StudioIntent::Title(take(7, 1))))
                .unwrap();
            assert!(!cancellation_requested(
                &receiver,
                &mut deferred,
                &mut rejected
            ));
            assert_eq!(rejected, 1);
            assert_eq!(
                deferred.back().and_then(StudioIntent::title_request),
                Some(7)
            );
        }

        /// Serves a title show: answers a `title_take` with its result,
        /// `title_changed`, and runtime realization, then drops the
        /// connection on the next command, after accepting it when
        /// `accept_then_drop` (so its reply is held for an event that never
        /// comes) or before any result otherwise.
        fn serve_worker_titles(
            listener: &TcpListener,
            command_seen: &SyncSender<CommandPayload>,
            accept_then_drop: bool,
        ) {
            let mut peer = HeartbeatPeer::accept(listener);
            peer.handshake_request();
            peer.send(&WireMessage::HandshakeResponse(heartbeat_handshake(
                HandshakeOutcome::Snapshot {
                    reason: SnapshotReason::NoCursor,
                },
            )));
            peer.send(&WireMessage::Snapshot(title_snapshot()));
            peer.send(&WireMessage::TitleState(title_state()));
            peer.send(&WireMessage::TitleAnimationState(title_animation_state()));
            peer.send(&WireMessage::TitleLayoutState(title_layout_state()));
            let mut answered = false;
            loop {
                let Some(line) = peer.next_line() else {
                    return;
                };
                match decode_line(&line).unwrap() {
                    WireMessage::Heartbeat(heartbeat) => {
                        if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                            HeartbeatAcknowledgementMessage {
                                server: heartbeat.server,
                                heartbeat_sequence: heartbeat.sequence,
                                received_at_ms: heartbeat.sent_at_ms,
                            },
                        )) {
                            return;
                        }
                    }
                    WireMessage::Command(command) => {
                        // Title commands carry their own base revision.
                        assert_eq!(command.expected_revision, None);
                        command_seen.send(command.payload).unwrap();
                        if answered {
                            if accept_then_drop {
                                peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                                    id: command.id,
                                    revision: title_snapshot().revision + 2,
                                    scheduled_frame: None,
                                }));
                            }
                            return;
                        }
                        answered = true;
                        let revision = title_snapshot().revision + 1;
                        peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                            id: command.id,
                            revision,
                            scheduled_frame: None,
                        }));
                        peer.send(&WireMessage::Event(taken_event(revision)));
                        peer.send(&WireMessage::RuntimeEvent(command_runtime_event(revision)));
                    }
                    other => panic!("unexpected peer message: {other:?}"),
                }
            }
        }

        #[test]
        fn worker_abandons_a_sent_title_command_on_connection_loss() {
            worker_routes_title_results_and_abandons_on_connection_loss(false);
        }

        #[test]
        fn worker_abandons_a_held_title_reply_on_connection_loss() {
            worker_routes_title_results_and_abandons_on_connection_loss(true);
        }

        fn worker_routes_title_results_and_abandons_on_connection_loss(accept_then_drop: bool) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let (command_seen, commands) = sync_channel(4);
            let server = thread::spawn(move || {
                serve_worker_titles(&listener, &command_seen, accept_then_drop);
            });
            let (request_sender, updates, worker) =
                spawn_existing_worker(address, "title-intent-test");
            let ready = receive_state_where(&updates, |state| {
                state.connection_status == StudioConnectionStatus::Ready
                    && state.project_state.is_some()
            });
            let project = ready.project_state.unwrap();
            let before = TitleSnapshot::from_state(&project, title_input().to_domain()).unwrap();
            assert!(!before.on_air);
            // The test session holds no permissions, so neither may be used.
            assert!(ready.title_access.is_ready() && !ready.title_access.can_air());

            request_sender
                .send(WorkerRequest::Intent(StudioIntent::Title(take(41, 1))))
                .unwrap();
            assert_eq!(
                commands.recv_timeout(HEARTBEAT_TEST_TIMEOUT).unwrap(),
                CommandPayload::TakeTitle {
                    input: title_input(),
                    channel: WireOverlayChannelId::new(1).unwrap(),
                    base_revision: 0,
                    fields: Vec::new(),
                }
            );
            // The acceptance is held until `title_changed` is applied, so
            // the reply already shows the title on air.
            let replied = receive_state_where(&updates, |state| !state.title_updates.is_empty());
            let [TitleUpdate::Reply(TitleReply::Applied { request, snapshot })] =
                replied.title_updates.as_slice()
            else {
                panic!("expected one applied reply: {:?}", replied.title_updates);
            };
            assert_eq!(*request, 41);
            assert!(snapshot.on_air);
            assert_eq!(snapshot.fields, before.fields);
            assert!(replied.error.is_none(), "{:?}", replied.error);

            request_sender
                .send(WorkerRequest::Intent(StudioIntent::Title(command(
                    42,
                    TitleCommandBody::OffAir,
                ))))
                .unwrap();
            assert_eq!(
                commands.recv_timeout(HEARTBEAT_TEST_TIMEOUT).unwrap(),
                CommandPayload::TitleOffAir {
                    input: title_input()
                }
            );
            let lost = receive_state_where(&updates, |state| !state.title_updates.is_empty());
            assert_eq!(lost.title_updates, [TitleUpdate::Abandoned { request: 42 }]);
            assert_ne!(lost.connection_status, StudioConnectionStatus::Ready);
            assert!(!lost.title_access.is_ready());

            request_sender.send(WorkerRequest::Shutdown).unwrap();
            worker.join().unwrap();
            server.join().unwrap();
        }

        /// One user preset fading an element in over 12 frames.
        fn user_preset_entry(name: &str) -> fm_protocol::AnimationPresetEntry {
            use fm_animation::{
                Clip, Easing, Keyframe, MotionTarget, Phase, PhaseMotion, Property, Timebase,
                Track, TrackKey, Value,
            };
            let clip = Clip::from_tracks(
                Timebase::new(fm_types::FrameRate::new(30, 1).unwrap()),
                12,
                0,
                vec![Track::new(
                    TrackKey::new(MotionTarget, Phase::In, Property::Opacity),
                    vec![
                        Keyframe::new(0, Value::Scalar(0), Easing::CubicOut),
                        Keyframe::new(12, Value::Scalar(255), Easing::Linear),
                    ],
                )],
            )
            .unwrap();
            fm_protocol::AnimationPresetEntry {
                preset: core::num::NonZeroU32::new(1).unwrap(),
                name: name.to_owned(),
                phase: Phase::In,
                motion: Box::new(PhaseMotion::new(clip, 200, 50).unwrap()),
            }
        }

        /// Serves the title show with one user preset (Protocol 2.34) and
        /// accepts one library command, announcing the renamed preset.
        fn serve_worker_presets(
            listener: &TcpListener,
            command_seen: &SyncSender<(Option<u64>, CommandPayload)>,
        ) {
            let mut peer = HeartbeatPeer::accept(listener);
            peer.handshake_request();
            let handshake = heartbeat_handshake(HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            });
            peer.send(&WireMessage::HandshakeResponse(handshake));
            peer.send(&WireMessage::Snapshot(SnapshotMessage {
                production_clocks: Vec::new(),
                animation_preset_states: 1,
                media_states: 0,
                paged_states: 0,
                cue_list_states: 0,
                script_states: 0,
                shortcut_states: 0,
                still_states: 0,
                media_list_states: 0,
                input_categories: Vec::new(),
                transition_favorites: fm_protocol::TransitionFavoriteStatus::defaults(),
                ..title_snapshot()
            }));
            peer.send(&WireMessage::TitleState(title_state()));
            peer.send(&WireMessage::TitleAnimationState(title_animation_state()));
            peer.send(&WireMessage::TitleLayoutState(title_layout_state()));
            peer.send(&WireMessage::AnimationPresetState(
                fm_protocol::AnimationPresetStateMessage {
                    revision: title_snapshot().revision,
                    entry: user_preset_entry("Fade up"),
                },
            ));
            loop {
                let Some(line) = peer.next_line() else {
                    return;
                };
                match decode_line(&line).unwrap() {
                    WireMessage::Heartbeat(heartbeat) => {
                        if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                            HeartbeatAcknowledgementMessage {
                                server: heartbeat.server,
                                heartbeat_sequence: heartbeat.sequence,
                                received_at_ms: heartbeat.sent_at_ms,
                            },
                        )) {
                            return;
                        }
                    }
                    WireMessage::Command(command) => {
                        command_seen
                            .send((command.expected_revision, command.payload.clone()))
                            .unwrap();
                        let CommandPayload::RenameAnimationPreset { name, .. } = command.payload
                        else {
                            panic!("expected animation_preset_rename");
                        };
                        let revision = title_snapshot().revision + 1;
                        peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                            id: command.id,
                            revision,
                            scheduled_frame: None,
                        }));
                        peer.send(&WireMessage::Event(EventMessage {
                            payload: EventPayload::AnimationPresetChanged(
                                fm_protocol::AnimationPresetChange::Set {
                                    index: 0,
                                    entry: user_preset_entry(&name),
                                },
                            ),
                            ..command_event(revision)
                        }));
                        peer.send(&WireMessage::RuntimeEvent(command_runtime_event(revision)));
                    }
                    other => panic!("unexpected peer message: {other:?}"),
                }
            }
        }

        /// GX-011, Protocol 2.34: the worker replicates the project's user
        /// presets from the snapshot's `animation_preset_state` records,
        /// sends library edits without a project revision precondition (the
        /// server checks them against the library), and follows
        /// `animation_preset_changed`.
        #[test]
        fn worker_replicates_user_presets_and_sends_library_edits() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let (command_seen, commands) = sync_channel(4);
            let server = thread::spawn(move || serve_worker_presets(&listener, &command_seen));
            let (request_sender, updates, worker) =
                spawn_existing_worker(address, "user-presets-test");
            let names = |state: &StudioUiState| -> Vec<String> {
                state
                    .project_state
                    .as_ref()
                    .map(|project| {
                        project
                            .animation_presets()
                            .entries()
                            .iter()
                            .map(|entry| entry.name.clone())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let ready = receive_state_where(&updates, |state| {
                state.connection_status == StudioConnectionStatus::Ready
                    && state
                        .project_state
                        .as_ref()
                        .is_some_and(fm_ui_model::ProjectState::animation_presets_complete)
            });
            assert_eq!(names(&ready), ["Fade up"]);

            request_sender
                .send(WorkerRequest::Intent(StudioIntent::AnimationPreset(
                    CommandPayload::RenameAnimationPreset {
                        preset: core::num::NonZeroU32::new(1).unwrap(),
                        name: "Fade in".to_owned(),
                    },
                )))
                .unwrap();
            let (expected, _) = commands.recv_timeout(HEARTBEAT_TEST_TIMEOUT).unwrap();
            assert_eq!(expected, None);
            let renamed = receive_state_where(&updates, |state| names(state) == ["Fade in"]);
            assert!(renamed.error.is_none(), "{:?}", renamed.error);

            request_sender.send(WorkerRequest::Shutdown).unwrap();
            worker.join().unwrap();
            server.join().unwrap();
        }

        /// A small test preview with some transparent pixels.
        fn preview_pixels() -> (u16, u16, Vec<u8>) {
            let (width, height) = (64_u16, 36_u16);
            let pixels = (0..usize::from(width) * usize::from(height))
                .flat_map(|index| {
                    let value = u8::try_from(index % 251).unwrap();
                    [value, 255 - value, 40, if index % 7 == 0 { 0 } else { 255 }]
                })
                .collect();
            (width, height, pixels)
        }

        /// Serves the title show with its animation: accepts the first
        /// `title_animation_set` (result, `title_animation_changed`,
        /// realization), refuses the second as stale, and answers each exact
        /// preview request with a rendered frame.
        fn serve_worker_animation(
            listener: &TcpListener,
            command_seen: &SyncSender<(Option<u64>, CommandPayload)>,
        ) {
            let mut peer = HeartbeatPeer::accept(listener);
            peer.handshake_request();
            let handshake = heartbeat_handshake(HandshakeOutcome::Snapshot {
                reason: SnapshotReason::NoCursor,
            });
            let server = handshake.server.clone();
            peer.send(&WireMessage::HandshakeResponse(handshake));
            peer.send(&WireMessage::Snapshot(title_snapshot()));
            peer.send(&WireMessage::TitleState(title_state()));
            peer.send(&WireMessage::TitleAnimationState(title_animation_state()));
            peer.send(&WireMessage::TitleLayoutState(title_layout_state()));
            let mut answered = 0;
            loop {
                let Some(line) = peer.next_line() else {
                    return;
                };
                match decode_line(&line).unwrap() {
                    WireMessage::Heartbeat(heartbeat) => {
                        if !peer.send_unless_closed(&WireMessage::HeartbeatAcknowledgement(
                            HeartbeatAcknowledgementMessage {
                                server: heartbeat.server,
                                heartbeat_sequence: heartbeat.sequence,
                                received_at_ms: heartbeat.sent_at_ms,
                            },
                        )) {
                            return;
                        }
                    }
                    WireMessage::Command(command) => {
                        command_seen
                            .send((command.expected_revision, command.payload.clone()))
                            .unwrap();
                        let revision = title_snapshot().revision + 1;
                        if answered == 0 {
                            answered += 1;
                            let CommandPayload::SetTitleAnimation { clip, .. } = command.payload
                            else {
                                panic!("expected title_animation_set");
                            };
                            peer.send(&WireMessage::CommandResult(CommandResult::Accepted {
                                id: command.id,
                                revision,
                                scheduled_frame: None,
                            }));
                            peer.send(&WireMessage::Event(EventMessage {
                                payload: EventPayload::TitleAnimationChanged {
                                    inputs: vec![title_input()],
                                    animation_revision: 3,
                                    clip,
                                },
                                ..command_event(revision)
                            }));
                            peer.send(&WireMessage::RuntimeEvent(command_runtime_event(revision)));
                        } else {
                            peer.send(&WireMessage::CommandResult(CommandResult::Rejected {
                                id: command.id,
                                code: "conflict".to_owned(),
                                message: "the animation changed".to_owned(),
                                fields: vec![fm_protocol::FieldIssue {
                                    field: "base_revision".to_owned(),
                                    code: "revision_conflict".to_owned(),
                                    message: "animation revision is 9".to_owned(),
                                }],
                                current_revision: revision,
                                retryable: false,
                                reason: None,
                            }));
                        }
                    }
                    WireMessage::TitlePreviewRequest(request) => {
                        assert_eq!(request.input, title_input());
                        let (width, height, pixels) = preview_pixels();
                        let qoi = fm_protocol::encode_qoi_rgba(width, height, &pixels).unwrap();
                        for part in fm_protocol::title_preview_parts(
                            &server,
                            &request.request_id,
                            request.input,
                            3,
                            request.clip.is_some(),
                            width,
                            height,
                            &qoi,
                        ) {
                            peer.send(&WireMessage::TitlePreviewFrame(part));
                        }
                    }
                    other => panic!("unexpected peer message: {other:?}"),
                }
            }
        }

        #[test]
        #[allow(clippy::too_many_lines)] // one session: layout, save, conflict, preview
        fn worker_saves_animation_edits_reports_conflicts_and_shows_exact_previews() {
            use fm_animation::{AnimationPreset, Phase};
            use fm_ui_model::animation_editor::TargetKind;
            use fm_ui_model::title_animation::{
                AnimationRefusal, AnimationSaveStatus, AuthoritySync, TitleAnimationBinding,
            };

            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let (command_seen, commands) = sync_channel(4);
            let server = thread::spawn(move || serve_worker_animation(&listener, &command_seen));
            let (request_sender, updates, worker) =
                spawn_existing_worker(address, "title-animation-test");
            let input = title_input().to_domain();
            let animation = |state: &StudioUiState| {
                state
                    .project_state
                    .as_ref()
                    .and_then(|project| project.title(input))
                    .and_then(|title| title.animation.clone())
            };
            let ready = receive_state_where(&updates, |state| {
                state.connection_status == StudioConnectionStatus::Ready
                    && animation(state).is_some()
            });
            assert!(ready.title_previews, "TCP sessions request exact previews");

            // The replicated layout reaches the Animation window as its
            // design: every element by name and kind, the unanimated one too.
            let mut shell = StudioShell::default();
            crate::animation::publish_title_designs(&mut shell, &ready);
            let design = shell
                .title_design(input)
                .expect("the layout arrived")
                .clone();
            assert_eq!(design.canvas, (1_920, 1_080));
            let outlines: Vec<(&str, TargetKind)> = design
                .elements
                .iter()
                .map(|outline| (outline.name.as_str(), outline.kind))
                .collect();
            assert_eq!(
                outlines,
                [("Bar", TargetKind::Shape), ("Name", TargetKind::Text)]
            );
            let mut binding = TitleAnimationBinding::new(input, &animation(&ready).unwrap());
            binding.set_design(&design);
            assert!(binding.has_design());

            // A preset on the element that does not move yet applies locally
            // as one undo step and is saved as `title_animation_set` on its
            // base revision, without a project revision precondition.
            let name = fm_protocol::WireTitleElementId::new(NonZeroU128::new(2).unwrap());
            assert!(
                binding
                    .document()
                    .clip()
                    .tracks()
                    .iter()
                    .all(|track| track.key.target != name)
            );
            binding
                .document_mut()
                .apply_preset(name, Phase::In, AnimationPreset::SlideFromLeft, 20)
                .unwrap();
            assert_eq!(binding.document().undo_depth(), 1);
            let payload = binding.poll_save(true).unwrap();
            request_sender
                .send(WorkerRequest::Intent(StudioIntent::TitleAnimation(payload)))
                .unwrap();
            let (expected, sent) = commands.recv_timeout(HEARTBEAT_TEST_TIMEOUT).unwrap();
            assert_eq!(expected, None);
            let CommandPayload::SetTitleAnimation {
                input: wire,
                base_revision,
                clip,
            } = sent
            else {
                panic!("expected title_animation_set, got {sent:?}");
            };
            assert_eq!((wire, base_revision), (title_input(), 2));
            assert_eq!(clip.in_frames(), 20);
            assert!(
                clip.tracks()
                    .iter()
                    .any(|track| track.key.target == name && track.key.phase == Phase::In),
                "the unanimated element now moves"
            );
            let saved = receive_state_where(&updates, |state| {
                state.pending_commands == 0
                    && animation(state).is_some_and(|status| status.revision == 3)
            });
            assert!(saved.error.is_none(), "{:?}", saved.error);
            assert_eq!(
                binding.sync(&animation(&saved).unwrap()),
                AuthoritySync::Saved
            );
            assert_eq!(binding.status(), AnimationSaveStatus::Saved);

            // A stale save is refused as a conflict, published for the window.
            binding.document_mut().extend_phase(Phase::In, 30).unwrap();
            let payload = binding.poll_save(true).unwrap();
            request_sender
                .send(WorkerRequest::Intent(StudioIntent::TitleAnimation(payload)))
                .unwrap();
            let (_, sent) = commands.recv_timeout(HEARTBEAT_TEST_TIMEOUT).unwrap();
            assert!(matches!(
                sent,
                CommandPayload::SetTitleAnimation {
                    base_revision: 3,
                    ..
                }
            ));
            let refused =
                receive_state_where(&updates, |state| state.title_animation_refusal.is_some());
            let refusal = refused.title_animation_refusal.unwrap();
            assert_eq!(refusal.input, input);
            assert!(refusal.conflict);
            binding.refused(AnimationRefusal::Conflict);
            assert_eq!(binding.status(), AnimationSaveStatus::Conflict);

            // The draft's exact preview comes back as a decoded image.
            binding.want_preview(Duration::ZERO);
            let request = binding
                .poll_preview(Duration::from_secs(1), true)
                .expect("a preview is due");
            assert!(request.clip.is_some(), "the unsaved draft is previewed");
            let request_id = request.request_id.clone();
            request_sender
                .send(WorkerRequest::Intent(StudioIntent::TitlePreview(request)))
                .unwrap();
            let previewed = receive_state_where(&updates, |state| {
                state
                    .title_preview
                    .as_ref()
                    .is_some_and(|image| image.request_id == request_id)
            });
            let image = previewed.title_preview.unwrap();
            let (width, height, pixels) = preview_pixels();
            assert_eq!(
                (image.width, image.height, image.draft),
                (width, height, true)
            );
            assert_eq!(&image.rgba[..], &pixels[..]);
            assert!(binding.receive_preview(&request_id).is_some());
            assert!(previewed.title_preview_failed.is_none());

            request_sender.send(WorkerRequest::Shutdown).unwrap();
            worker.join().unwrap();
            server.join().unwrap();
        }

        #[test]
        fn a_plugin_status_request_never_replaces_a_queued_preview() {
            let mut pending = PendingIntents::new();
            let preview = fm_protocol::ScenePreviewRequest {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: "anim-preview-1".to_owned(),
                input: title_input(),
                sample: fm_protocol::TitlePreviewSample::Hold,
                width: 64,
                height: 36,
                clip: None,
            };
            pending
                .push(StudioIntent::ScenePreview(preview.clone()))
                .unwrap();
            let status = |id: &str| {
                StudioIntent::AudioPluginStatus(fm_protocol::AudioPluginStatusRequest {
                    request_id: id.to_owned(),
                    target: fm_protocol::AudioDspTarget::Input(title_input()),
                })
            };
            pending.push(status("plugin-status-1")).unwrap();
            pending.push(status("plugin-status-2")).unwrap();
            let queued: Vec<_> = pending.intents.iter().cloned().collect();
            assert_eq!(
                queued,
                vec![
                    StudioIntent::ScenePreview(preview),
                    status("plugin-status-2"),
                ]
            );
            assert!(intent_payload(status("x"), None).is_err());
        }

        #[test]
        fn queued_exact_previews_coalesce_to_the_latest() {
            let request = |id: &str| fm_protocol::TitlePreviewRequest {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: id.to_owned(),
                input: title_input(),
                sample: fm_protocol::TitlePreviewSample::Hold,
                width: 64,
                height: 36,
                clip: None,
                fields: Vec::new(),
            };
            let mut pending = PendingIntents::new();
            pending
                .push(StudioIntent::TitlePreview(request("anim-preview-1")))
                .unwrap();
            pending
                .push(StudioIntent::TitlePreview(request("anim-preview-2")))
                .unwrap();
            let queued: Vec<_> = pending.intents.iter().cloned().collect();
            assert_eq!(
                queued,
                vec![StudioIntent::TitlePreview(request("anim-preview-2"))]
            );
            assert!(intent_payload(StudioIntent::TitlePreview(request("x")), None).is_err());
            // A scene preview replaces a queued title preview: one canvas,
            // latest wins.
            let scene = fm_protocol::ScenePreviewRequest {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: "anim-preview-3".to_owned(),
                input: title_input(),
                sample: fm_protocol::TitlePreviewSample::Hold,
                width: 64,
                height: 36,
                clip: None,
            };
            pending
                .push(StudioIntent::ScenePreview(scene.clone()))
                .unwrap();
            let queued: Vec<_> = pending.intents.iter().cloned().collect();
            assert_eq!(queued, vec![StudioIntent::ScenePreview(scene.clone())]);
            assert!(intent_payload(StudioIntent::ScenePreview(scene), None).is_err());
            // A Replay multiview is the same latest-wins canvas.
            let replay = fm_protocol::ReplayPreviewRequest {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: "replay-preview-4".to_owned(),
                input: title_input(),
                width: 320,
                height: 180,
            };
            pending
                .push(StudioIntent::ReplayPreview(replay.clone()))
                .unwrap();
            let queued: Vec<_> = pending.intents.iter().cloned().collect();
            assert_eq!(queued, vec![StudioIntent::ReplayPreview(replay.clone())]);
            assert!(intent_payload(StudioIntent::ReplayPreview(replay), None).is_err());
            // A live multiview output frame is latest-wins too.
            let frame = fm_protocol::MultiviewFrameRequest {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: "studio-multiview-frame-1-multiview-5".to_owned(),
                slot: 1,
                view: fm_protocol::WireMultiviewView::Multiview,
                width: 320,
                height: 180,
            };
            pending
                .push(StudioIntent::MultiviewFrame(frame.clone()))
                .unwrap();
            let queued: Vec<_> = pending.intents.iter().cloned().collect();
            assert_eq!(queued, vec![StudioIntent::MultiviewFrame(frame.clone())]);
            assert!(intent_payload(StudioIntent::MultiviewFrame(frame), None).is_err());
            assert!(
                intent_payload(
                    StudioIntent::MultiviewPreview {
                        slot: 1,
                        view: fm_protocol::WireMultiviewView::Multiview,
                        x: 12,
                        y: 7,
                        width: 64,
                        height: 36,
                    },
                    None,
                )
                .is_err()
            );
        }
    }
}
