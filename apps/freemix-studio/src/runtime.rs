use std::{
    env,
    error::Error,
    fmt,
    net::SocketAddr,
    num::NonZeroU128,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use fm_client::{
    Client, ConnectionState, ReconnectBackoff, SessionEvent, TcpSession, TcpSessionError,
};
use fm_protocol::{
    AudioPluginStatusRequest, CommandMessage, CommandPayload, FrozenStillRequest,
    FrozenStillResponse, HeartbeatMessage, MultiviewFrameRequest, ReplayPreviewRequest,
    ScenePreviewRequest, TitlePreviewRequest,
};
use fm_record_doc::{BextLoudness, RecordBus, RecorderTrackMap, TrackLimits};
use fm_types::ProjectId;
use fm_ui_egui::{
    DisplayOutputAnswer, FrozenStillCapture, RecorderTrackBus, RecorderTrackFileState,
    RecorderTrackFileView, RecorderTrackLayout, RecorderTrackLimitsView, RecorderTrackLoudnessView,
    RecorderTrackMapView, RecorderTrackRecordingState, RecorderTrackSource,
    RecorderTrackStatusView, RecorderTrackView, TitleAnimationRefusal, TitleUpdate,
};

use crate::titles::TitleRelay;

use crate::{
    ConnectionConfig, ControlTransport, DaemonSupervisor, ReadinessRecord, StudioConfig,
    SupervisorError, SupervisorState, native_client_config,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifecycleState {
    LaunchingDaemon,
    DaemonExited { code: Option<i32> },
    DaemonFailed,
    RestartLimitReached,
    Disconnected,
    Connecting,
    Synchronizing,
    Ready,
    Backoff(ReconnectBackoff),
    ResyncRequired,
    ProtocolMismatch,
}

#[derive(Debug)]
pub enum StudioError {
    Supervisor(SupervisorError),
    Client(fm_client::ClientError),
    Session(TcpSessionError),
    BackoffNotElapsed {
        required: Duration,
        supplied: Duration,
    },
    NoSupervisedDaemon,
    MissingWebSocketToken,
}

impl fmt::Display for StudioError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Supervisor(error) => error.fmt(formatter),
            Self::Client(error) => error.fmt(formatter),
            Self::Session(error) => error.fmt(formatter),
            Self::BackoffNotElapsed { required, supplied } => write!(
                formatter,
                "reconnect backoff not elapsed: required {required:?}, supplied {supplied:?}"
            ),
            Self::NoSupervisedDaemon => {
                formatter.write_str("runtime does not own a supervised daemon")
            }
            Self::MissingWebSocketToken => {
                formatter.write_str("FREEMIXD_WEB_TOKEN is missing or empty")
            }
        }
    }
}

impl Error for StudioError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Supervisor(error) => Some(error),
            Self::Client(error) => Some(error),
            Self::Session(error) => Some(error),
            Self::BackoffNotElapsed { .. }
            | Self::NoSupervisedDaemon
            | Self::MissingWebSocketToken => None,
        }
    }
}

impl From<SupervisorError> for StudioError {
    fn from(value: SupervisorError) -> Self {
        Self::Supervisor(value)
    }
}

impl From<fm_client::ClientError> for StudioError {
    fn from(value: fm_client::ClientError) -> Self {
        Self::Client(value)
    }
}

impl From<TcpSessionError> for StudioError {
    fn from(value: TcpSessionError) -> Self {
        Self::Session(value)
    }
}

/// The server lists the UI has asked for: once it has (or a list is
/// known), every (re)connect asks for that list again.
#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools)] // one independent wish per server list
struct WantedLists {
    /// The display inventory (Protocol 2.42).
    display_inventory: bool,
    /// The capture devices (IN-001, Protocol 2.47).
    capture_devices: bool,
    /// The system audio devices (AU-011, Protocol 2.68).
    system_audio_devices: bool,
    /// The headphone output devices (AU-001, Protocol 2.102).
    audio_output_devices: bool,
    /// The web gateway status (RC-007, Protocol 2.71).
    web_access: bool,
    /// The screens and windows the server can capture (IN-011).
    screen_capture_targets: bool,
}

/// A synchronous Studio control runtime. All clocks and waits are caller-owned.
#[derive(Debug)]
pub struct StudioRuntime {
    supervisor: Option<DaemonSupervisor>,
    address: SocketAddr,
    session: TcpSession,
    transport: ControlTransport,
    /// Correlates title-editor commands with this session's results.
    titles: TitleRelay,
    /// The latest refused or lost exact title preview; every publication
    /// carries it so the UI cannot miss it.
    preview_failed: Option<String>,
    /// The latest refused title animation save, carried the same way.
    animation_refusal: Option<TitleAnimationRefusal>,
    /// The server lists the UI has asked for.
    wanted: WantedLists,
    /// Whether the UI shows the input bank and so wants the live input
    /// thumbnail feed (Protocol 2.59); every (re)connect subscribes again
    /// while it does.
    input_thumbnails_wanted: bool,
    /// The latest answer per display-output slot to this session's set or
    /// clear, carried the same way.
    display_output_answers: [Option<DisplayOutputAnswer>; fm_protocol::MAX_DISPLAY_OUTPUTS],
    /// The latest production-clock readings (SW-013, Protocol 2.149).
    clocks: Vec<fm_protocol::ProductionClockStatus>,
    /// The diagnostics request ID a clock refresh awaits, and when it was
    /// sent, if one is in flight.
    clocks_request: Option<(String, std::time::Instant)>,
    /// The latest clock refusal or request failure the window shows.
    clocks_error: Option<String>,
    /// The served project's latest autosave and startup-recovery status
    /// (RC-012, Protocol 2.188/2.189), from an initial sync or on-demand answer.
    project_recovery: Option<fm_protocol::ProjectRecoveryStatusMessage>,
    /// The project recovery request ID awaiting an answer, and when it was
    /// sent, if one is in flight.
    project_recovery_request: Option<(String, std::time::Instant)>,
    /// The latest project recovery refusal or request failure.
    project_recovery_error: Option<String>,
    /// The remote project bundle request awaiting an answer, and when sent.
    project_bundle_request: Option<(String, std::time::Instant)>,
    /// The latest answered remote project bundle outcome (RC-012, Protocol 2.190).
    project_bundle_outcome: Option<fm_protocol::ProjectBundleOutcome>,
    /// The latest project bundle refusal or request failure.
    project_bundle_error: Option<String>,
    /// The project switch request awaiting an answer, and when it was sent.
    project_switch_request: Option<(String, std::time::Instant)>,
    /// The latest accepted controlled live project switch (RC-012, Protocol
    /// 2.191).
    project_switch: Option<fm_protocol::ProjectSwitchResponse>,
    /// The latest project switch refusal or request failure.
    project_switch_error: Option<String>,
    /// The latest frozen-input PNG the daemon exported (SW-016).
    frozen_still: Option<FrozenStillCapture>,
    /// The frozen-still request ID awaiting an answer, and when it was sent,
    /// if one is in flight.
    still_request: Option<(String, std::time::Instant)>,
    /// The latest frozen-still refusal or request failure.
    still_error: Option<String>,
    /// Every alias's current effects, from reads and locally applied edits.
    alias_effects: std::collections::BTreeMap<fm_types::InputId, Vec<fm_protocol::WireLayerEffect>>,
    /// The alias-effect read awaiting an answer, with its input and send time.
    alias_effects_request: Option<(String, fm_types::InputId, std::time::Instant)>,
    /// The latest alias-effect read refusal, with its input.
    alias_effects_error: Option<(fm_types::InputId, String)>,
    /// The latest title data-binding preview state per title (GX-005,
    /// Protocol 2.181), from reads and post-operation refreshes.
    title_preview_states:
        std::collections::BTreeMap<fm_types::InputId, fm_protocol::TitlePreviewStateResponse>,
    /// The preview-state read awaiting an answer, with its input and send time.
    title_preview_state_request: Option<(String, fm_types::InputId, std::time::Instant)>,
    /// The latest preview-state read refusal, with its input.
    title_preview_state_error: Option<(fm_types::InputId, String)>,
    /// The latest title row-cursor state per title (GX-005, Protocol 2.183).
    title_row_cursors:
        std::collections::BTreeMap<fm_types::InputId, fm_protocol::TitleRowCursorResponse>,
    /// The row-cursor request awaiting an answer, with its input, whether it
    /// staged or bound the row (so its preview state should refresh), and
    /// send time.
    title_row_cursor_request: Option<(String, fm_types::InputId, bool, std::time::Instant)>,
    /// The latest row-cursor refusal, with its input.
    title_row_cursor_error: Option<(fm_types::InputId, String)>,
    /// The latest scoreboard state per title (GX-003, Protocol 2.176).
    scoreboard_states:
        std::collections::BTreeMap<fm_types::InputId, fm_protocol::ScoreboardStateResponse>,
    /// The scoreboard state read awaiting an answer, with its input.
    scoreboard_state_request: Option<(String, fm_types::InputId, std::time::Instant)>,
    /// The latest scoreboard state read refusal, with its input.
    scoreboard_state_error: Option<(fm_types::InputId, String)>,
    /// The latest crawl state per title (GX-003, Protocol 2.181).
    crawl_states: std::collections::BTreeMap<fm_types::InputId, fm_protocol::CrawlStateResponse>,
    /// The crawl state read awaiting an answer, with its input.
    crawl_state_request: Option<(String, fm_types::InputId, std::time::Instant)>,
    /// The latest crawl state read refusal, with its input.
    crawl_state_error: Option<(fm_types::InputId, String)>,
    /// The daemon's two independent multiview definitions (SW-011, Protocol 2.182).
    multiviews: Vec<fm_protocol::WireMultiviewSlot>,
    /// The multiview request awaiting an answer.
    multiview_request: Option<(String, std::time::Instant)>,
    /// The latest multiview refusal, if any.
    multiview_error: Option<String>,
    /// The supervised project bundle, when Studio owns the daemon.
    project_bundle: Option<PathBuf>,
    /// Each recorder slot's authored track map, read from the bundle.
    record_track_maps: [Option<RecorderTrackMapView>; 2],
    /// Each slot's canonical track-map document, exactly as stored.
    record_track_documents: [Option<String>; 2],
    /// The daemon-written live track-file status per slot.
    record_track_status: [Option<RecorderTrackStatusView>; 2],
    /// The project's authored track-file rollover limits.
    record_track_limits: RecorderTrackLimitsView,
    /// The project's authored track loudness metadata, when published.
    record_track_loudness: Option<RecorderTrackLoudnessView>,
    /// Why the bundle's track maps could not be read, if they could not.
    record_track_error: Option<String>,
    /// The file stamps the published track views were read at, so an
    /// external edit of the bundle is noticed without a manual refresh.
    record_track_stamp: RecordTrackStamp,
}

/// Modification stamp of every recorder track document in a bundle.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct RecordTrackStamp {
    maps: [Option<(SystemTime, u64)>; 2],
    limits: Option<(SystemTime, u64)>,
    loudness: Option<(SystemTime, u64)>,
}

impl StudioRuntime {
    /// Creates a disconnected runtime, launching a supervised daemon when requested.
    ///
    /// # Errors
    ///
    /// Returns an error for daemon startup/readiness or invalid client configuration.
    pub fn new(config: StudioConfig) -> Result<Self, StudioError> {
        Self::new_cancellable(config, Duration::from_millis(50), || false)
    }

    /// Creates a disconnected runtime with cancellable supervised readiness.
    ///
    /// # Errors
    ///
    /// Returns startup, readiness, cancellation, or client configuration errors.
    pub fn new_cancellable(
        config: StudioConfig,
        poll_interval: Duration,
        cancelled: impl FnMut() -> bool,
    ) -> Result<Self, StudioError> {
        let transport = config.transport;
        let project_bundle = match &config.connection {
            ConnectionConfig::Supervised(supervised) => Some(supervised.project_bundle.clone()),
            ConnectionConfig::Existing(_) => None,
        };
        let record_track_stamp = record_track_stamp(project_bundle.as_deref());
        let loaded = load_record_track_views(project_bundle.as_deref());
        let record_track_maps = loaded.maps;
        let record_track_documents = loaded.documents;
        let record_track_status = loaded.statuses;
        let record_track_limits = loaded.limits;
        let record_track_loudness = loaded.loudness;
        let record_track_error = loaded.error;
        let (supervisor, address, project_id) = match config.connection {
            ConnectionConfig::Supervised(supervised) => {
                let supervisor = DaemonSupervisor::launch_cancellable(
                    supervised,
                    config.restart_policy,
                    poll_interval,
                    cancelled,
                )?;
                let readiness = supervisor
                    .readiness()
                    .ok_or(StudioError::Supervisor(SupervisorError::MissingReadiness))?;
                (Some(supervisor), readiness.address, readiness.project_id)
            }
            ConnectionConfig::Existing(existing) => {
                (None, existing.address, existing.expected_project_id)
            }
        };
        let client = Client::new(native_client_config(
            config.desired_role,
            config.client_id,
            project_id,
        ))?;
        Ok(Self {
            supervisor,
            address,
            session: TcpSession::new(client),
            transport,
            titles: TitleRelay::default(),
            preview_failed: None,
            animation_refusal: None,
            wanted: WantedLists::default(),
            input_thumbnails_wanted: false,
            display_output_answers: [const { None }; fm_protocol::MAX_DISPLAY_OUTPUTS],
            clocks: Vec::new(),
            clocks_request: None,
            clocks_error: None,
            project_recovery: None,
            project_recovery_request: None,
            project_recovery_error: None,
            project_bundle_request: None,
            project_bundle_outcome: None,
            project_bundle_error: None,
            project_switch_request: None,
            project_switch: None,
            project_switch_error: None,
            frozen_still: None,
            still_request: None,
            still_error: None,
            alias_effects: std::collections::BTreeMap::new(),
            alias_effects_request: None,
            alias_effects_error: None,
            title_preview_states: std::collections::BTreeMap::new(),
            title_preview_state_request: None,
            title_preview_state_error: None,
            title_row_cursors: std::collections::BTreeMap::new(),
            title_row_cursor_request: None,
            title_row_cursor_error: None,
            scoreboard_states: std::collections::BTreeMap::new(),
            scoreboard_state_request: None,
            scoreboard_state_error: None,
            crawl_states: std::collections::BTreeMap::new(),
            crawl_state_request: None,
            crawl_state_error: None,
            multiviews: Vec::new(),
            multiview_request: None,
            multiview_error: None,
            project_bundle,
            record_track_maps,
            record_track_documents,
            record_track_status,
            record_track_limits,
            record_track_loudness,
            record_track_error,
            record_track_stamp,
        })
    }

    #[must_use]
    pub const fn session(&self) -> &TcpSession {
        &self.session
    }

    #[must_use]
    pub const fn session_mut(&mut self) -> &mut TcpSession {
        &mut self.session
    }

    /// The control transport this runtime connects with.
    #[must_use]
    pub const fn transport(&self) -> ControlTransport {
        self.transport
    }

    /// Sends one exact title preview request. A request that cannot be
    /// sent (no raw TCP connection, or the write failed) is recorded as
    /// failed for the UI instead; previews are lossy and never retried.
    pub(crate) fn send_title_preview(&mut self, request: TitlePreviewRequest) {
        let request_id = request.request_id.clone();
        let sent = self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self.session.send_title_preview(request).is_ok();
        if !sent {
            self.preview_failed = Some(request_id);
        }
    }

    /// Sends one exact scene preview request (Protocol 2.32), failing it
    /// for the UI like [`Self::send_title_preview`] when it cannot go out.
    pub(crate) fn send_scene_preview(&mut self, request: ScenePreviewRequest) {
        let request_id = request.request_id.clone();
        let sent = self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self.session.send_scene_preview(request).is_ok();
        if !sent {
            self.preview_failed = Some(request_id);
        }
    }

    /// Sends one audio plugin status request (2.129, AU-006). The answer is
    /// read from [`TcpSession::latest_audio_plugin_status`].
    pub(crate) fn request_audio_plugin_status(&mut self, request: AudioPluginStatusRequest) {
        if self.transport == ControlTransport::Tcp && self.session.is_connected() {
            let _ = self.session.request_audio_plugin_status(request);
        }
    }

    /// Sends one exact Replay multiview request (OR-014), failing it for
    /// the UI like [`Self::send_title_preview`] when it cannot go out.
    pub(crate) fn send_replay_preview(&mut self, request: ReplayPreviewRequest) {
        let request_id = request.request_id.clone();
        let sent = self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self.session.send_replay_preview(request).is_ok();
        if !sent {
            self.preview_failed = Some(request_id);
        }
    }

    /// Sends one live multiview output frame request (SW-011, Protocol
    /// 2.184). A request that cannot be sent is recorded for the panel;
    /// frames are lossy and latest-wins, so it is never retried.
    pub(crate) fn send_multiview_frame(&mut self, request: MultiviewFrameRequest) {
        let sent = self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self.session.send_multiview_frame(request).is_ok();
        if !sent {
            self.multiview_error =
                Some("the live multiview frame could not be requested".to_owned());
        }
    }

    /// Records that the UI wants the display inventory without asking now
    /// (the session is recovering); the next (re)connect asks for it.
    pub(crate) const fn want_display_inventory(&mut self) {
        self.wanted.display_inventory = true;
    }

    /// Asks the server for its connected displays (Protocol 2.42); the
    /// reply updates the replicated inventory. Returns whether the request
    /// went out; one that cannot be sent is dropped, and the next
    /// (re)connect asks again.
    pub(crate) fn request_display_inventory(&mut self) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.wanted.display_inventory = true;
        let request_id = format!(
            "studio-displays-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_display_inventory_request(fm_protocol::DisplayInventoryRequest { request_id })
                .is_ok()
    }

    /// Records that the UI wants the capture devices without asking now
    /// (the session is recovering); the next (re)connect asks for them.
    pub(crate) const fn want_capture_devices(&mut self) {
        self.wanted.capture_devices = true;
    }

    /// Asks the server for its capture devices (IN-001, Protocol 2.47);
    /// the reply updates the replicated capture inventory. Returns whether
    /// the request went out; one that cannot be sent is dropped, and the
    /// next (re)connect asks again.
    pub(crate) fn request_capture_devices(&mut self) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.wanted.capture_devices = true;
        let request_id = format!(
            "studio-capture-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_capture_devices_request(fm_protocol::CaptureDevicesRequest { request_id })
                .is_ok()
    }

    /// Asks the server for one document page's notes or thumbnail
    /// (IN-014); the answer lands in the session's page answers. Returns
    /// whether the request went out.
    pub(crate) fn request_paged_page(&mut self, request: fm_protocol::PagedPageRequest) -> bool {
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self.session.send_paged_page_request(request).is_ok()
    }

    /// Records that the UI wants the system audio devices without asking
    /// now (the session is recovering); the next (re)connect asks for them.
    pub(crate) const fn want_system_audio_devices(&mut self) {
        self.wanted.system_audio_devices = true;
    }

    /// Asks the server for its system audio capture devices (AU-011,
    /// Protocol 2.68); the reply updates the replicated device list.
    /// Returns whether the request went out; one that cannot be sent is
    /// dropped, and the next (re)connect asks again.
    pub(crate) fn request_system_audio_devices(&mut self) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.wanted.system_audio_devices = true;
        let request_id = format!(
            "studio-system-audio-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_system_audio_devices_request(fm_protocol::SystemAudioDevicesRequest {
                    request_id,
                })
                .is_ok()
    }

    /// Records that the UI wants the headphone output devices without
    /// asking now (the session is recovering); the next (re)connect asks
    /// for them.
    pub(crate) const fn want_audio_output_devices(&mut self) {
        self.wanted.audio_output_devices = true;
    }

    /// Asks the server for its headphone output devices (AU-001, Protocol
    /// 2.102); the reply updates the replicated device list. Returns
    /// whether the request went out; one that cannot be sent is dropped,
    /// and the next (re)connect asks again.
    pub(crate) fn request_audio_output_devices(&mut self) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.wanted.audio_output_devices = true;
        let request_id = format!(
            "studio-audio-output-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_audio_output_devices_request(fm_protocol::AudioOutputDevicesRequest {
                    request_id,
                })
                .is_ok()
    }

    /// Records that the UI wants the web gateway status without asking now
    /// (the session is recovering); the next (re)connect asks for it.
    pub(crate) const fn want_web_access(&mut self) {
        self.wanted.web_access = true;
    }

    /// Sends one web access request (RC-007, Protocol 2.71): a status
    /// read, or starting or cancelling pairing, or revoking a device. The
    /// answer updates the replicated web access state. Returns whether the
    /// request went out; one that cannot be sent is dropped (a pairing or
    /// revoke is never replayed), and the next (re)connect asks for the
    /// status again.
    pub(crate) fn request_web_access(&mut self, action: fm_protocol::WebAccessAction) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.wanted.web_access = true;
        let request_id = format!(
            "studio-web-access-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_web_access_request(fm_protocol::WebAccessRequest { request_id, action })
                .is_ok()
    }

    /// Acknowledges, silences, or unsilences one daemon alert rule (RC-015,
    /// Protocol 2.109). Returns whether the request went out; the daemon's
    /// answering `health_status` updates the health view.
    pub(crate) fn request_health_alert(
        &mut self,
        rule: fm_protocol::HealthAlertRule,
        action: fm_protocol::HealthAlertAction,
    ) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request_id = format!(
            "studio-health-alert-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_health_alert_request(fm_protocol::HealthAlertRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id,
                    rule,
                    action,
                })
                .is_ok()
    }

    /// Each recorder slot's authored track map (AU-010).
    #[must_use]
    pub(crate) fn record_track_maps(&self) -> &[Option<RecorderTrackMapView>; 2] {
        &self.record_track_maps
    }

    /// Each slot's canonical track-map document, as stored.
    #[must_use]
    pub(crate) fn record_track_documents(&self) -> &[Option<String>; 2] {
        &self.record_track_documents
    }

    /// The daemon-written live track-file status per slot.
    #[must_use]
    pub(crate) fn record_track_status(&self) -> &[Option<RecorderTrackStatusView>; 2] {
        &self.record_track_status
    }

    /// The project's authored track-file rollover limits.
    #[must_use]
    pub(crate) const fn record_track_limits(&self) -> RecorderTrackLimitsView {
        self.record_track_limits
    }

    /// Validates and saves the project's track-file rollover limits into the
    /// supervised bundle. Returns whether they were written.
    pub(crate) fn save_recorder_track_limits(
        &mut self,
        max_seconds: Option<u32>,
        max_bytes: Option<u64>,
    ) -> bool {
        let Some(bundle) = &self.project_bundle else {
            self.record_track_error = Some(
                "track-file limits can be saved only into a supervised project bundle".to_owned(),
            );
            return false;
        };
        let limits = match TrackLimits::new(max_seconds, max_bytes) {
            Ok(limits) => limits,
            Err(error) => {
                self.record_track_error = Some(format!("recorder track limits: {error}"));
                return false;
            }
        };
        match write_recorder_track_limits(bundle, limits) {
            Ok(()) => {
                self.record_track_limits = limits_view(limits);
                self.record_track_error = None;
                true
            }
            Err(error) => {
                self.record_track_error = Some(error);
                false
            }
        }
    }

    /// Validates and saves one slot's track-map document into the supervised
    /// bundle, replacing the stored map. Returns whether it was written and
    /// reloads the console views.
    pub(crate) fn save_recorder_track_map(&mut self, slot: u8, document: &str) -> bool {
        let Some(bundle) = &self.project_bundle else {
            self.record_track_error =
                Some("a track map can be saved only into a supervised project bundle".to_owned());
            return false;
        };
        let index = usize::from(slot).saturating_sub(1);
        if index >= 2 {
            self.record_track_error = Some(format!("recorder slot {slot} is out of range"));
            return false;
        }
        match write_recorder_track_map(bundle, index, document) {
            Ok(map) => {
                self.record_track_maps[index] = Some(track_map_view(usize::from(slot), &map));
                self.record_track_documents[index] = Some(document.to_owned());
                self.record_track_error = None;
                true
            }
            Err(error) => {
                self.record_track_error = Some(error);
                false
            }
        }
    }

    /// The project's authored track loudness metadata, when published.
    #[must_use]
    pub(crate) const fn record_track_loudness(&self) -> Option<RecorderTrackLoudnessView> {
        self.record_track_loudness
    }

    /// Publishes or removes the project's track loudness document. Returns
    /// whether the bundle was written.
    pub(crate) fn save_recorder_track_loudness(
        &mut self,
        loudness: Option<RecorderTrackLoudnessView>,
    ) -> bool {
        let Some(bundle) = &self.project_bundle else {
            self.record_track_error = Some(
                "track loudness can be saved only into a supervised project bundle".to_owned(),
            );
            return false;
        };
        let result = match loudness {
            Some(view) => write_recorder_track_loudness(
                bundle,
                BextLoudness {
                    integrated_lufs: view.integrated_lufs,
                    range_lu: view.range_lu,
                    max_true_peak_dbtp: view.max_true_peak_dbtp,
                    max_momentary_lufs: view.max_momentary_lufs,
                    max_short_term_lufs: view.max_short_term_lufs,
                },
            ),
            None => remove_recorder_track_loudness(bundle),
        };
        match result {
            Ok(()) => {
                self.record_track_loudness = loudness;
                self.record_track_stamp = record_track_stamp(Some(bundle));
                self.record_track_error = None;
                true
            }
            Err(error) => {
                self.record_track_error = Some(error);
                false
            }
        }
    }

    /// Why the supervised bundle's track maps could not be read, if they
    /// could not.
    #[must_use]
    pub(crate) fn record_track_error(&self) -> Option<&str> {
        self.record_track_error.as_deref()
    }

    /// Whether this Studio has the supervised project bundle locally.
    #[must_use]
    pub(crate) const fn record_tracks_local(&self) -> bool {
        self.project_bundle.is_some()
    }

    /// Re-reads the bundle's recorder track documents when any changed on
    /// disk since the last read, so an external edit (another Studio, the
    /// CLI, or an operator) reaches the console without a manual refresh.
    pub(crate) fn refresh_record_track_views_if_changed(&mut self) -> bool {
        let Some(loaded) = reload_changed_record_track_views(
            self.project_bundle.as_deref(),
            &mut self.record_track_stamp,
        ) else {
            return false;
        };
        self.record_track_maps = loaded.maps;
        self.record_track_documents = loaded.documents;
        self.record_track_status = loaded.statuses;
        self.record_track_limits = loaded.limits;
        self.record_track_loudness = loaded.loudness;
        self.record_track_error = loaded.error;
        true
    }

    /// Re-reads the supervised bundle's recorder track maps (AU-010).
    pub(crate) fn reload_record_track_views(&mut self) {
        let loaded = load_record_track_views(self.project_bundle.as_deref());
        self.record_track_maps = loaded.maps;
        self.record_track_documents = loaded.documents;
        self.record_track_status = loaded.statuses;
        self.record_track_limits = loaded.limits;
        self.record_track_loudness = loaded.loudness;
        self.record_track_error = loaded.error;
        self.record_track_stamp = record_track_stamp(self.project_bundle.as_deref());
    }

    /// The latest production-clock readings (SW-013), in name order.
    #[must_use]
    pub(crate) fn clocks(&self) -> &[fm_protocol::ProductionClockStatus] {
        &self.clocks
    }

    /// The latest clock refusal or request failure the clocks window
    /// shows, if any.
    #[must_use]
    pub(crate) fn clocks_error(&self) -> Option<&str> {
        self.clocks_error.as_deref()
    }

    /// Asks the daemon for every production clock's reading (SW-013,
    /// Protocol 2.149) without blocking; the answer arrives as
    /// [`SessionEvent::DiagnosticsResponse`] and is applied with
    /// [`Self::apply_clocks_response`].
    pub(crate) fn request_clocks(&mut self) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.clocks_request = None;
            self.clocks_error = Some("the control connection is not ready".to_owned());
            return false;
        }
        if let Some((_, sent_at)) = &self.clocks_request {
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                // One reading request is already in flight; the next window
                // refresh asks again.
                return false;
            }
            // A lost or unanswered request must not wedge every later one.
            self.clocks_request = None;
        }
        let request_id = format!(
            "studio-clocks-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self.session.send_diagnostics_request(&request_id).is_ok();
        if sent {
            self.clocks_request = Some((request_id, std::time::Instant::now()));
            self.clocks_error = None;
        } else {
            self.clocks_error = Some("the clock readings could not be requested".to_owned());
        }
        sent
    }

    /// Applies one diagnostics answer: every production clock's reading.
    pub(crate) fn apply_clocks_response(&mut self, response: &fm_protocol::DiagnosticsResponse) {
        if self
            .clocks_request
            .as_ref()
            .is_some_and(|(request_id, _)| request_id == &response.request_id)
        {
            self.clocks_request = None;
        }
        self.clocks.clone_from(&response.production_clocks);
        self.clocks_error = None;
    }

    /// The served project's latest autosave and startup-recovery status
    /// (RC-012).
    #[must_use]
    pub(crate) const fn project_recovery(
        &self,
    ) -> Option<&fm_protocol::ProjectRecoveryStatusMessage> {
        self.project_recovery.as_ref()
    }

    /// The latest project recovery refusal or request failure, if any.
    #[must_use]
    pub(crate) fn project_recovery_error(&self) -> Option<&str> {
        self.project_recovery_error.as_deref()
    }

    /// Whether an on-demand project recovery request is awaiting its answer.
    #[must_use]
    pub(crate) fn project_recovery_pending(&self) -> bool {
        self.project_recovery_request.is_some()
    }

    /// Asks the daemon for one on-demand project recovery operation (RC-012,
    /// Protocol 2.189): status, an autosave generation, or a manifest
    /// checkpoint. The answer arrives as
    /// [`SessionEvent::ProjectRecoveryResponse`] and is applied with
    /// [`Self::apply_project_recovery_response`].
    pub(crate) fn request_project_recovery(
        &mut self,
        operation: fm_protocol::ProjectRecoveryOperation,
    ) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.project_recovery_request = None;
            self.project_recovery_error = Some("the control connection is not ready".to_owned());
            return false;
        }
        if let Some((_, sent_at)) = &self.project_recovery_request {
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            self.project_recovery_request = None;
        }
        let request_id = format!(
            "studio-project-recovery-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_project_recovery_request(fm_protocol::ProjectRecoveryRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                    operation,
                })
                .is_ok();
        if sent {
            self.project_recovery_request = Some((request_id, std::time::Instant::now()));
            self.project_recovery_error = None;
        } else {
            self.project_recovery_error =
                Some("the project recovery request could not be sent".to_owned());
        }
        sent
    }

    /// Applies one answered project recovery operation (RC-012): the response
    /// carries the bundle's latest status and the generation or saved revision.
    pub(crate) fn apply_project_recovery_response(
        &mut self,
        response: &fm_protocol::ProjectRecoveryResponse,
    ) {
        if self
            .project_recovery_request
            .as_ref()
            .is_some_and(|(request_id, _)| request_id == &response.request_id)
        {
            self.project_recovery_request = None;
        }
        self.project_recovery = Some(response.status.clone());
        self.project_recovery_error = None;
    }

    /// Records a refusal or failure for one project recovery request.
    pub(crate) fn apply_project_recovery_error(&mut self, request_id: &str, message: String) {
        if self
            .project_recovery_request
            .as_ref()
            .is_some_and(|(pending, _)| pending == request_id)
        {
            self.project_recovery_request = None;
            self.project_recovery_error = Some(message);
        }
    }

    /// The latest accepted controlled live project switch (RC-012, Protocol
    /// 2.191).
    #[must_use]
    pub(crate) const fn project_switch(&self) -> Option<&fm_protocol::ProjectSwitchResponse> {
        self.project_switch.as_ref()
    }

    /// The latest project switch refusal or request failure, if any.
    #[must_use]
    pub(crate) fn project_switch_error(&self) -> Option<&str> {
        self.project_switch_error.as_deref()
    }

    /// Whether a controlled project switch request is awaiting its answer.
    #[must_use]
    pub(crate) fn project_switch_pending(&self) -> bool {
        self.project_switch_request.is_some()
    }

    /// Clears an unanswered project switch request, for example on
    /// disconnect.
    pub(crate) fn clear_project_switch_request(&mut self) {
        self.project_switch_request = None;
    }

    /// Sends one controlled live project switch request (RC-012, Protocol
    /// 2.191) on the raw TCP transport. The accepted answer arrives as
    /// [`SessionEvent::ProjectSwitchAccepted`] and is applied with
    /// [`Self::apply_project_switch_accepted`]; a refusal arrives as
    /// [`SessionEvent::ServerError`] naming this request.
    pub(crate) fn request_project_switch(
        &mut self,
        operation: fm_protocol::ProjectSwitchOperation,
    ) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.project_switch_request = None;
            self.project_switch_error = Some("the control connection is not ready".to_owned());
            return false;
        }
        if let Some((_, sent_at)) = &self.project_switch_request {
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            self.project_switch_request = None;
        }
        if self.transport != ControlTransport::Tcp {
            self.project_switch_error =
                Some("project switching requires a raw TCP control connection".to_owned());
            return false;
        }
        let request_id = format!(
            "studio-project-switch-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self
            .session
            .send_project_switch_request(fm_protocol::ProjectSwitchRequest {
                protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                request_id: request_id.clone(),
                operation,
            })
            .is_ok();
        if sent {
            self.project_switch_request = Some((request_id, std::time::Instant::now()));
            self.project_switch_error = None;
        } else {
            self.project_switch_error =
                Some("the project switch request could not be sent".to_owned());
        }
        sent
    }

    /// Records a refusal or failure for one project switch request.
    pub(crate) fn apply_project_switch_error(&mut self, request_id: &str, message: String) {
        if self
            .project_switch_request
            .as_ref()
            .is_some_and(|(pending, _)| pending == request_id)
        {
            self.project_switch_request = None;
            self.project_switch_error = Some(message);
        }
    }

    /// Applies an accepted controlled project switch (RC-012, Protocol
    /// 2.191): clears the pending request, records the target outcome, and
    /// has a supervised runtime adopt the returned host bundle and target
    /// project identity so its next restart launches that bundle and rejects
    /// any other identity; the client itself has already reset for a fresh
    /// snapshot against the target identity.
    pub(crate) fn apply_project_switch_accepted(
        &mut self,
        response: &fm_protocol::ProjectSwitchResponse,
    ) {
        if self
            .project_switch_request
            .as_ref()
            .is_some_and(|(request_id, _)| request_id == &response.request_id)
        {
            self.project_switch_request = None;
        }
        self.project_switch = Some(response.clone());
        let Some(project_id) = response
            .target_identity
            .project_id
            .parse::<u128>()
            .ok()
            .and_then(NonZeroU128::new)
            .map(ProjectId::new)
            .filter(|project_id| project_id.to_string() == response.target_identity.project_id)
        else {
            self.project_switch_error =
                Some("controlled project switch named an invalid project identity".to_owned());
            return;
        };
        if let Some(supervisor) = &mut self.supervisor {
            let bundle = PathBuf::from(&response.target_bundle);
            supervisor.adopt_project_switch(bundle.clone(), project_id);
            self.project_bundle = Some(bundle);
            self.reload_record_track_views();
        }
        self.project_switch_error = None;
    }

    /// The latest remote project bundle outcome (RC-012, Protocol 2.190).
    #[must_use]
    pub(crate) const fn project_bundle_outcome(
        &self,
    ) -> Option<&fm_protocol::ProjectBundleOutcome> {
        self.project_bundle_outcome.as_ref()
    }

    /// The latest project bundle refusal or request failure, if any.
    #[must_use]
    pub(crate) fn project_bundle_error(&self) -> Option<&str> {
        self.project_bundle_error.as_deref()
    }

    /// Whether a remote project bundle operation is awaiting its answer.
    #[must_use]
    pub(crate) fn project_bundle_pending(&self) -> bool {
        self.project_bundle_request.is_some()
    }

    /// Clears an unanswered project bundle request, for example on disconnect.
    pub(crate) fn clear_project_bundle_request(&mut self) {
        self.project_bundle_request = None;
    }

    /// Sends one remote project bundle operation (RC-012, Protocol 2.190) on
    /// the raw TCP transport; the answer arrives as
    /// [`SessionEvent::ProjectBundleResponse`] and is applied with
    /// [`Self::apply_project_bundle_response`].
    pub(crate) fn request_project_bundle(
        &mut self,
        operation: fm_protocol::ProjectBundleOperation,
    ) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.project_bundle_request = None;
            self.project_bundle_error = Some("the control connection is not ready".to_owned());
            return false;
        }
        if self.project_bundle_request.is_some() {
            return false;
        }
        let request_id = format!(
            "studio-project-bundle-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_project_bundle_request(fm_protocol::ProjectBundleRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                    operation,
                })
                .is_ok();
        if sent {
            self.project_bundle_request = Some((request_id, std::time::Instant::now()));
            self.project_bundle_error = None;
        } else {
            self.project_bundle_error =
                Some("the project bundle request could not be sent".to_owned());
        }
        sent
    }

    /// Applies one answered remote project bundle operation.
    pub(crate) fn apply_project_bundle_response(
        &mut self,
        response: &fm_protocol::ProjectBundleResponse,
    ) {
        if self
            .project_bundle_request
            .as_ref()
            .is_some_and(|(request_id, _)| request_id == &response.request_id)
        {
            self.project_bundle_request = None;
        }
        self.project_bundle_outcome = Some(response.outcome.clone());
        self.project_bundle_error = None;
    }

    /// Records a refusal or failure for one project bundle request.
    pub(crate) fn apply_project_bundle_error(&mut self, request_id: &str, message: String) {
        if self
            .project_bundle_request
            .as_ref()
            .is_some_and(|(pending, _)| pending == request_id)
        {
            self.project_bundle_request = None;
            self.project_bundle_error = Some(message);
        }
    }

    /// Operates one production clock (SW-013, Protocol 2.150) without
    /// blocking; the answer arrives as
    /// [`SessionEvent::ClockControlResponse`].
    pub(crate) fn request_clock_control(
        &mut self,
        name: &str,
        operation: fm_protocol::ClockControlOperation,
    ) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !fm_protocol::clock_name_is_valid(name) {
            self.clocks_error = Some("the clock name is not valid".to_owned());
            return false;
        }
        if !self.session.is_connected() {
            self.clocks_error = Some("the control connection is not ready".to_owned());
            return false;
        }
        let request_id = format!(
            "studio-clock-control-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_clock_control_request(fm_protocol::ClockControlRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id,
                    name: name.to_owned(),
                    operation,
                })
                .is_ok();
        if sent {
            self.clocks_error = None;
        } else {
            self.clocks_error = Some("the clock control could not be sent".to_owned());
        }
        sent
    }

    /// Applies the daemon's answer to one clock control: an accepted
    /// operation carries the clock's reading; a refusal carries its reason.
    pub(crate) fn apply_clock_control_response(
        &mut self,
        response: &fm_protocol::ClockControlResponse,
    ) {
        if !response.accepted {
            self.clocks_error = response
                .error
                .clone()
                .or_else(|| Some("the daemon refused the clock control".to_owned()));
            return;
        }
        self.clocks_error = None;
        let Some(reading) = &response.reading else {
            return;
        };
        match self
            .clocks
            .binary_search_by(|clock| clock.name.cmp(&reading.name))
        {
            Ok(index) => self.clocks[index] = reading.clone(),
            Err(index) => self.clocks.insert(index, reading.clone()),
        }
    }

    /// The latest frozen-input PNG the daemon exported (SW-016).
    #[must_use]
    pub(crate) fn frozen_still(&self) -> Option<&FrozenStillCapture> {
        self.frozen_still.as_ref()
    }

    /// The latest frozen-still refusal or request failure, if any.
    #[must_use]
    pub(crate) fn frozen_still_error(&self) -> Option<&str> {
        self.still_error.as_deref()
    }

    /// Every alias's current effects learned by a read or an applied edit.
    #[must_use]
    pub(crate) fn alias_effects(
        &self,
    ) -> &std::collections::BTreeMap<fm_types::InputId, Vec<fm_protocol::WireLayerEffect>> {
        &self.alias_effects
    }

    /// The latest alias-effect read refusal, with its input.
    #[must_use]
    pub(crate) fn alias_effects_error(&self) -> Option<(fm_types::InputId, &str)> {
        self.alias_effects_error
            .as_ref()
            .map(|(input, message)| (*input, message.as_str()))
    }

    /// Asks the daemon for `input`'s current effect list (IN-024, Protocol
    /// 2.168) without blocking; the answer arrives as
    /// [`SessionEvent::AliasEffectsResponse`].
    pub(crate) fn request_alias_effects(&mut self, input: fm_types::InputId) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.alias_effects_error =
                Some((input, "the control connection is not ready".to_owned()));
            return false;
        }
        if let Some((_, pending, sent_at)) = &self.alias_effects_request {
            if *pending == input && sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            self.alias_effects_request = None;
        }
        let request_id = format!(
            "studio-alias-effects-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_alias_effects_request(fm_protocol::AliasEffectsRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                    input: fm_protocol::WireInputId::from_domain(input),
                })
                .is_ok();
        if sent {
            self.alias_effects_request = Some((request_id, input, std::time::Instant::now()));
            self.alias_effects_error = None;
        } else {
            self.alias_effects_error = Some((
                input,
                "the alias-effects request could not be sent".to_owned(),
            ));
        }
        sent
    }

    /// Applies the daemon's alias-effect answer.
    pub(crate) fn apply_alias_effects_response(
        &mut self,
        response: &fm_protocol::AliasEffectsResponse,
    ) {
        if self
            .alias_effects_request
            .as_ref()
            .is_some_and(|(request_id, _, _)| request_id == &response.request_id)
        {
            self.alias_effects_request = None;
        }
        self.alias_effects
            .insert(response.input.to_domain(), response.effects.clone());
        self.alias_effects_error = None;
    }

    /// Records an alias-effect refusal naming `request_id`, when it is the
    /// read this runtime awaits.
    pub(crate) fn apply_alias_effects_error(&mut self, request_id: &str, message: String) {
        if let Some((id, input, _)) = &self.alias_effects_request
            && id == request_id
        {
            self.alias_effects_error = Some((*input, message));
            self.alias_effects_request = None;
        }
    }

    /// Every title's latest data-binding preview state learned by this
    /// session (GX-005, Protocol 2.181).
    #[must_use]
    pub(crate) fn title_preview_states(
        &self,
    ) -> &std::collections::BTreeMap<fm_types::InputId, fm_protocol::TitlePreviewStateResponse>
    {
        &self.title_preview_states
    }

    /// The latest title preview state read refusal, with its input.
    #[must_use]
    pub(crate) fn title_preview_state_error(&self) -> Option<(fm_types::InputId, &str)> {
        self.title_preview_state_error
            .as_ref()
            .map(|(input, message)| (*input, message.as_str()))
    }

    /// Asks the daemon for `input`'s current data-binding preview state
    /// (GX-005, Protocol 2.181) without blocking; the answer arrives as
    /// [`SessionEvent::TitlePreviewStateResponse`].
    pub(crate) fn request_title_preview_state(&mut self, input: fm_types::InputId) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.title_preview_state_error =
                Some((input, "the control connection is not ready".to_owned()));
            return false;
        }
        if let Some((_, pending, sent_at)) = &self.title_preview_state_request {
            if *pending == input && sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            self.title_preview_state_request = None;
        }
        let request_id = format!(
            "studio-title-preview-state-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_title_preview_state_request(fm_protocol::TitlePreviewStateRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                    input: fm_protocol::WireInputId::from_domain(input),
                })
                .is_ok();
        if sent {
            self.title_preview_state_request = Some((request_id, input, std::time::Instant::now()));
            self.title_preview_state_error = None;
        } else {
            self.title_preview_state_error = Some((
                input,
                "the title preview state request could not be sent".to_owned(),
            ));
        }
        sent
    }

    /// Applies the daemon's title data-binding preview state answer.
    pub(crate) fn apply_title_preview_state_response(
        &mut self,
        response: &fm_protocol::TitlePreviewStateResponse,
    ) {
        if self
            .title_preview_state_request
            .as_ref()
            .is_some_and(|(request_id, _, _)| request_id == &response.request_id)
        {
            self.title_preview_state_request = None;
        }
        self.title_preview_states
            .insert(response.input.to_domain(), response.clone());
        self.title_preview_state_error = None;
    }

    /// Records a title preview state refusal naming `request_id`, when it is
    /// the read this runtime awaits.
    pub(crate) fn apply_title_preview_state_error(&mut self, request_id: &str, message: String) {
        if let Some((id, input, _)) = &self.title_preview_state_request
            && id == request_id
        {
            self.title_preview_state_error = Some((*input, message));
            self.title_preview_state_request = None;
        }
    }

    /// Every title's latest row-cursor state learned by this session.
    #[must_use]
    pub(crate) fn title_row_cursors(
        &self,
    ) -> &std::collections::BTreeMap<fm_types::InputId, fm_protocol::TitleRowCursorResponse> {
        &self.title_row_cursors
    }

    /// The latest row-cursor refusal, with its input.
    #[must_use]
    pub(crate) fn title_row_cursor_error(&self) -> Option<(fm_types::InputId, &str)> {
        self.title_row_cursor_error
            .as_ref()
            .map(|(input, message)| (*input, message.as_str()))
    }

    /// Sends one title row-cursor operation (GX-005, Protocol 2.183) without
    /// blocking; the answer updates [`Self::title_row_cursors`].
    pub(crate) fn request_title_row_cursor(
        &mut self,
        input: fm_types::InputId,
        operation: fm_protocol::TitleRowCursorOperation,
    ) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.title_row_cursor_error =
                Some((input, "the control connection is not ready".to_owned()));
            return false;
        }
        if let Some((_, pending, _, sent_at)) = &self.title_row_cursor_request {
            if *pending == input && sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            self.title_row_cursor_request = None;
        }
        let refresh_preview = matches!(
            operation,
            fm_protocol::TitleRowCursorOperation::Stage { .. }
                | fm_protocol::TitleRowCursorOperation::Bind { .. }
        );
        let request_id = format!(
            "studio-title-row-cursor-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_title_row_cursor_request(fm_protocol::TitleRowCursorRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                    input: fm_protocol::WireInputId::from_domain(input),
                    operation,
                })
                .is_ok();
        if sent {
            self.title_row_cursor_request = Some((
                request_id,
                input,
                refresh_preview,
                std::time::Instant::now(),
            ));
            self.title_row_cursor_error = None;
        } else {
            self.title_row_cursor_error = Some((
                input,
                "the title row cursor request could not be sent".to_owned(),
            ));
        }
        sent
    }

    /// Applies the daemon's title row-cursor answer.
    pub(crate) fn apply_title_row_cursor_response(
        &mut self,
        response: &fm_protocol::TitleRowCursorResponse,
    ) {
        let mut refresh_preview = false;
        if let Some((request_id, _, refresh, _)) = &self.title_row_cursor_request
            && request_id == &response.request_id
        {
            refresh_preview = *refresh;
            self.title_row_cursor_request = None;
        }
        self.title_row_cursors
            .insert(response.input.to_domain(), response.clone());
        self.title_row_cursor_error = None;
        if refresh_preview && response.error.is_none() {
            let input = response.input.to_domain();
            let _ = self.request_title_preview_state(input);
        }
    }

    /// Records a title row-cursor refusal naming `request_id`, when it is the
    /// request this runtime awaits.
    pub(crate) fn apply_title_row_cursor_error(&mut self, request_id: &str, message: String) {
        if let Some((id, input, _, _)) = &self.title_row_cursor_request
            && id == request_id
        {
            self.title_row_cursor_error = Some((*input, message));
            self.title_row_cursor_request = None;
        }
    }

    /// Every title's latest scoreboard state learned by this session.
    #[must_use]
    pub(crate) fn scoreboard_states(
        &self,
    ) -> &std::collections::BTreeMap<fm_types::InputId, fm_protocol::ScoreboardStateResponse> {
        &self.scoreboard_states
    }

    /// The latest scoreboard state read refusal, with its input.
    #[must_use]
    pub(crate) fn scoreboard_state_error(&self) -> Option<(fm_types::InputId, &str)> {
        self.scoreboard_state_error
            .as_ref()
            .map(|(input, message)| (*input, message.as_str()))
    }

    /// Asks the daemon for `input`'s current scoreboard state (GX-003,
    /// Protocol 2.176) without blocking; the answer arrives as
    /// [`SessionEvent::ScoreboardStateResponse`].
    pub(crate) fn request_scoreboard_state(&mut self, input: fm_types::InputId) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.scoreboard_state_error =
                Some((input, "the control connection is not ready".to_owned()));
            return false;
        }
        if let Some((_, pending, sent_at)) = &self.scoreboard_state_request {
            if *pending == input && sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            self.scoreboard_state_request = None;
        }
        let request_id = format!(
            "studio-scoreboard-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_scoreboard_state_request(fm_protocol::ScoreboardStateRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                    input: fm_protocol::WireInputId::from_domain(input),
                })
                .is_ok();
        if sent {
            self.scoreboard_state_request = Some((request_id, input, std::time::Instant::now()));
            self.scoreboard_state_error = None;
        } else {
            self.scoreboard_state_error = Some((
                input,
                "the scoreboard state request could not be sent".to_owned(),
            ));
        }
        sent
    }

    /// Applies the daemon's scoreboard state answer.
    pub(crate) fn apply_scoreboard_state_response(
        &mut self,
        response: &fm_protocol::ScoreboardStateResponse,
    ) {
        if self
            .scoreboard_state_request
            .as_ref()
            .is_some_and(|(request_id, _, _)| request_id == &response.request_id)
        {
            self.scoreboard_state_request = None;
        }
        self.scoreboard_states
            .insert(response.input.to_domain(), response.clone());
        self.scoreboard_state_error = None;
    }

    /// Records a scoreboard state refusal naming `request_id`.
    pub(crate) fn apply_scoreboard_state_error(&mut self, request_id: &str, message: String) {
        if let Some((id, input, _)) = &self.scoreboard_state_request
            && id == request_id
        {
            self.scoreboard_state_error = Some((*input, message));
            self.scoreboard_state_request = None;
        }
    }

    /// Every title's latest crawl state learned by this session.
    #[must_use]
    pub(crate) fn crawl_states(
        &self,
    ) -> &std::collections::BTreeMap<fm_types::InputId, fm_protocol::CrawlStateResponse> {
        &self.crawl_states
    }

    /// The latest crawl state read refusal, with its input.
    #[must_use]
    pub(crate) fn crawl_state_error(&self) -> Option<(fm_types::InputId, &str)> {
        self.crawl_state_error
            .as_ref()
            .map(|(input, message)| (*input, message.as_str()))
    }

    /// Asks the daemon for `input`'s current crawl state (GX-003, Protocol
    /// 2.181) without blocking.
    pub(crate) fn request_crawl_state(&mut self, input: fm_types::InputId) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.crawl_state_error =
                Some((input, "the control connection is not ready".to_owned()));
            return false;
        }
        if let Some((_, pending, sent_at)) = &self.crawl_state_request {
            if *pending == input && sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            self.crawl_state_request = None;
        }
        let request_id = format!(
            "studio-crawl-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_crawl_state_request(fm_protocol::CrawlStateRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                    input: fm_protocol::WireInputId::from_domain(input),
                })
                .is_ok();
        if sent {
            self.crawl_state_request = Some((request_id, input, std::time::Instant::now()));
            self.crawl_state_error = None;
        } else {
            self.crawl_state_error = Some((
                input,
                "the crawl state request could not be sent".to_owned(),
            ));
        }
        sent
    }

    /// Applies the daemon's crawl state answer.
    pub(crate) fn apply_crawl_state_response(
        &mut self,
        response: &fm_protocol::CrawlStateResponse,
    ) {
        if self
            .crawl_state_request
            .as_ref()
            .is_some_and(|(request_id, _, _)| request_id == &response.request_id)
        {
            self.crawl_state_request = None;
        }
        self.crawl_states
            .insert(response.input.to_domain(), response.clone());
        self.crawl_state_error = None;
    }

    /// Records a crawl state refusal naming `request_id`.
    pub(crate) fn apply_crawl_state_error(&mut self, request_id: &str, message: String) {
        if let Some((id, input, _)) = &self.crawl_state_request
            && id == request_id
        {
            self.crawl_state_error = Some((*input, message));
            self.crawl_state_request = None;
        }
    }

    /// The daemon's latest multiview definitions (SW-011, Protocol 2.182).
    #[must_use]
    pub(crate) fn multiviews(&self) -> &[fm_protocol::WireMultiviewSlot] {
        &self.multiviews
    }

    /// The latest multiview refusal, if any.
    #[must_use]
    pub(crate) fn multiview_error(&self) -> Option<&str> {
        self.multiview_error.as_deref()
    }

    /// Whether a multiview request is awaiting its answer.
    #[must_use]
    pub(crate) fn multiview_pending(&self) -> bool {
        self.multiview_request.is_some()
    }

    /// Sends one multiview read or edit request (SW-011, Protocol 2.182)
    /// without blocking.
    pub(crate) fn request_multiview(&mut self, operation: fm_protocol::MultiviewOperation) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.multiview_error = Some("the control connection is not ready".to_owned());
            return false;
        }
        if let Some((_, sent_at)) = &self.multiview_request {
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            self.multiview_request = None;
        }
        let request_id = format!(
            "studio-multiview-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_multiview_request(fm_protocol::MultiviewRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                    operation,
                })
                .is_ok();
        if sent {
            self.multiview_request = Some((request_id, std::time::Instant::now()));
            self.multiview_error = None;
        } else {
            self.multiview_error = Some("the multiviews request could not be sent".to_owned());
        }
        sent
    }

    /// Applies the daemon's multiview state answer.
    pub(crate) fn apply_multiview_response(&mut self, response: &fm_protocol::MultiviewResponse) {
        if self
            .multiview_request
            .as_ref()
            .is_some_and(|(request_id, _)| request_id == &response.request_id)
        {
            self.multiview_request = None;
        }
        self.multiviews.clone_from(&response.slots);
        self.multiview_error.clone_from(&response.error);
    }

    /// Records a multiview request refusal naming `request_id`. A refused
    /// live frame request has no pending slot and records its error for the
    /// Outputs panel directly.
    pub(crate) fn apply_multiview_error(&mut self, request_id: &str, message: String) {
        if request_id.starts_with("studio-multiview-frame-") {
            self.multiview_error = Some(message);
            return;
        }
        if self
            .multiview_request
            .as_ref()
            .is_some_and(|(id, _)| id == request_id)
        {
            self.multiview_error = Some(message);
            self.multiview_request = None;
        }
    }

    /// Records effects this Studio just applied, before the event arrives.
    pub(crate) fn set_alias_effects(
        &mut self,
        input: fm_types::InputId,
        effects: Vec<fm_protocol::WireLayerEffect>,
    ) {
        self.alias_effects.insert(input, effects);
    }

    /// Asks the daemon to export frozen `input`'s latched picture as a PNG
    /// (SW-016, Protocol 2.164) without blocking; the answer arrives as
    /// [`SessionEvent::FrozenStillResponse`].
    pub(crate) fn request_frozen_still(&mut self, input: fm_types::InputId) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if !self.session.is_connected() {
            self.still_error = Some("the control connection is not ready".to_owned());
            return false;
        }
        if let Some((_, sent_at)) = &self.still_request {
            if sent_at.elapsed() < std::time::Duration::from_secs(5) {
                return false;
            }
            // A lost answer must not wedge every later capture.
            self.still_request = None;
        }
        let request_id = format!(
            "studio-frozen-still-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let sent = self.transport == ControlTransport::Tcp
            && self
                .session
                .send_frozen_still_request(FrozenStillRequest {
                    protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                    input: fm_protocol::WireInputId::from_domain(input),
                })
                .is_ok();
        if sent {
            self.still_request = Some((request_id, std::time::Instant::now()));
            self.still_error = None;
        } else {
            self.still_error = Some("the frozen-still request could not be sent".to_owned());
        }
        sent
    }

    /// Applies the daemon's answer to one frozen-still request.
    pub(crate) fn apply_frozen_still_response(&mut self, response: &FrozenStillResponse) {
        if self
            .still_request
            .as_ref()
            .is_some_and(|(request_id, _)| request_id == &response.request_id)
        {
            self.still_request = None;
        }
        self.frozen_still = Some(FrozenStillCapture {
            input: response.input.to_domain(),
            width: response.width,
            height: response.height,
            asset_uri: response.asset_uri.clone(),
            path: response.path.clone(),
        });
        self.still_error = None;
    }

    /// Records a frozen-still refusal naming `request_id`, when it is the
    /// request this runtime awaits.
    pub(crate) fn apply_frozen_still_error(&mut self, request_id: &str, message: String) {
        if self
            .still_request
            .as_ref()
            .is_some_and(|(pending, _)| pending == request_id)
        {
            self.still_request = None;
            self.still_error = Some(message);
        }
    }

    /// Asks the server for one window of slideshow `input`'s slide list
    /// from `offset` (IN-009); the reply fills the replicated listing.
    /// Returns whether the request went out; the Media tab asks again for
    /// a window that never arrives.
    pub(crate) fn request_slideshow_slides(
        &mut self,
        input: fm_types::InputId,
        offset: u32,
    ) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request_id = format!(
            "studio-slides-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_slideshow_slides_request(fm_protocol::SlideshowSlidesRequest {
                    request_id,
                    input: fm_protocol::WireInputId::from_domain(input),
                    offset,
                    limit: fm_protocol::MAX_SLIDESHOW_SLIDES_PAGE,
                })
                .is_ok()
    }

    /// Records that the UI wants the capture targets without asking now
    /// (the session is recovering); the next (re)connect asks for them.
    pub(crate) const fn want_screen_capture_targets(&mut self) {
        self.wanted.screen_capture_targets = true;
    }

    /// Asks the server for the screens and windows it can capture
    /// (IN-011); the reply updates the replicated target list. Returns
    /// whether the request went out; one that cannot be sent is dropped,
    /// and the next (re)connect asks again.
    pub(crate) fn request_screen_capture_targets(&mut self) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.wanted.screen_capture_targets = true;
        let request_id = format!(
            "studio-screen-capture-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_screen_capture_targets_request(fm_protocol::ScreenCaptureTargetsRequest {
                    request_id,
                })
                .is_ok()
    }

    /// Asks the server's desktop to pick screen capture input `input`'s
    /// screen or window again (IN-011, Protocol 2.85). Returns whether the
    /// request went out; one that cannot be sent is dropped.
    pub(crate) fn pick_screen_capture(&mut self, input: fm_types::InputId) -> bool {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request_id = format!(
            "studio-screen-capture-pick-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_screen_capture_pick_request(fm_protocol::ScreenCapturePickRequest {
                    request_id,
                    input: fm_protocol::WireInputId::from_domain(input),
                })
                .is_ok()
    }

    /// Turns the live input thumbnail feed on or off (Protocol 2.59) and
    /// remembers the choice, so a (re)connect subscribes again while it is
    /// on. Returns whether the request went out; one that cannot be sent now
    /// is sent by the next (re)connect.
    pub(crate) fn set_input_thumbnails(&mut self, enabled: bool) -> bool {
        self.input_thumbnails_wanted = enabled;
        self.transport == ControlTransport::Tcp
            && self.session.is_connected()
            && self
                .session
                .send_input_thumbnail_subscription(enabled)
                .is_ok()
    }

    /// Remembers the thumbnail feed choice without sending it (the session
    /// is recovering); the next (re)connect subscribes when it is on.
    pub(crate) const fn set_input_thumbnails_later(&mut self, enabled: bool) {
        self.input_thumbnails_wanted = enabled;
    }

    /// Subscribes to the input thumbnail feed again after a (re)connect when
    /// the UI wants it: a fresh connection starts unsubscribed.
    fn resubscribe_input_thumbnails(&mut self) {
        if self.input_thumbnails_wanted {
            self.set_input_thumbnails(true);
        }
    }

    /// Records that the server refused or dropped preview `request_id`.
    pub(crate) fn note_preview_failure(&mut self, request_id: &str) {
        self.preview_failed = Some(request_id.to_owned());
    }

    /// The latest refused or lost exact preview.
    pub(crate) fn preview_failure(&self) -> Option<&str> {
        self.preview_failed.as_deref()
    }

    /// Records a refused title animation save.
    pub(crate) fn note_animation_refusal(&mut self, refusal: TitleAnimationRefusal) {
        self.animation_refusal = Some(refusal);
    }

    /// The latest refused title animation save.
    pub(crate) const fn animation_refusal(&self) -> Option<&TitleAnimationRefusal> {
        self.animation_refusal.as_ref()
    }

    /// Records the answer to a display-output set or clear.
    pub(crate) fn note_display_output_answer(&mut self, answer: DisplayOutputAnswer) {
        let index = answer.slot.index();
        self.display_output_answers[index] = Some(answer);
    }

    /// The latest answer per display-output slot.
    pub(crate) const fn display_output_answers(
        &self,
    ) -> &[Option<DisplayOutputAnswer>; fm_protocol::MAX_DISPLAY_OUTPUTS] {
        &self.display_output_answers
    }

    pub(crate) const fn titles_mut(&mut self) -> &mut TitleRelay {
        &mut self.titles
    }

    /// Resolves tracked title commands other than `keep`; see
    /// [`TitleRelay::settle`].
    pub(crate) fn settle_titles(&mut self, keep: Option<&str>) {
        self.titles.settle(self.session.client(), keep);
    }

    /// Advances the title relay against the client and drains its updates.
    pub(crate) fn take_title_updates(&mut self, ready: bool) -> Vec<TitleUpdate> {
        self.titles.observe(self.session.client(), ready)
    }

    #[must_use]
    pub const fn supervisor(&self) -> Option<&DaemonSupervisor> {
        self.supervisor.as_ref()
    }

    #[must_use]
    pub const fn address(&self) -> SocketAddr {
        self.address
    }

    /// Derives display lifecycle directly from process and protocol state.
    ///
    /// # Errors
    ///
    /// Returns an operating-system error while refreshing supervised process state.
    pub fn lifecycle(&mut self) -> Result<LifecycleState, StudioError> {
        if let Some(supervisor) = &mut self.supervisor {
            match supervisor.poll()? {
                SupervisorState::Launching => return Ok(LifecycleState::LaunchingDaemon),
                SupervisorState::Exited { code } => {
                    return Ok(LifecycleState::DaemonExited { code });
                }
                SupervisorState::Failed => return Ok(LifecycleState::DaemonFailed),
                SupervisorState::RestartLimitReached => {
                    return Ok(LifecycleState::RestartLimitReached);
                }
                SupervisorState::Ready(_) => {}
            }
        }
        Ok(match self.session.client().state() {
            ConnectionState::Disconnected => LifecycleState::Disconnected,
            ConnectionState::Connecting | ConnectionState::AwaitingHandshake => {
                LifecycleState::Connecting
            }
            ConnectionState::Synchronizing { .. } => LifecycleState::Synchronizing,
            ConnectionState::Ready => LifecycleState::Ready,
            ConnectionState::Backoff(backoff) => LifecycleState::Backoff(*backoff),
            ConnectionState::ResyncRequired { .. } => LifecycleState::ResyncRequired,
            ConnectionState::ProtocolMismatch { .. } => LifecycleState::ProtocolMismatch,
        })
    }

    /// Connects and synchronizes by snapshot or resume using the supplied timeout.
    ///
    /// # Errors
    ///
    /// Returns a transport, handshake, synchronization, or supervisor error.
    pub fn connect(&mut self, connect_timeout: Duration) -> Result<SessionEvent, StudioError> {
        if let Some(supervisor) = &mut self.supervisor {
            supervisor.poll()?;
        }
        self.connect_transport(connect_timeout, Duration::from_millis(50), || false, false)
    }

    /// Connects and synchronizes while polling a caller-owned cancellation source.
    ///
    /// # Errors
    ///
    /// Returns a transport, handshake, synchronization, cancellation, or supervisor error.
    pub fn connect_cancellable(
        &mut self,
        connect_timeout: Duration,
        poll_interval: Duration,
        cancelled: impl FnMut() -> bool,
    ) -> Result<SessionEvent, StudioError> {
        if let Some(supervisor) = &mut self.supervisor {
            supervisor.poll()?;
        }
        self.connect_transport(connect_timeout, poll_interval, cancelled, true)
    }

    fn connect_transport(
        &mut self,
        connect_timeout: Duration,
        poll_interval: Duration,
        mut cancelled: impl FnMut() -> bool,
        cancellable_tcp: bool,
    ) -> Result<SessionEvent, StudioError> {
        let event = match self.transport {
            ControlTransport::Tcp if cancellable_tcp => self.session.connect_cancellable(
                self.address(),
                connect_timeout,
                poll_interval,
                cancelled,
            )?,
            ControlTransport::Tcp => self.session.connect(self.address(), connect_timeout)?,
            ControlTransport::WebSocket => {
                let token = env::var("FREEMIXD_WEB_TOKEN")
                    .ok()
                    .filter(|token| !token.is_empty())
                    .ok_or(StudioError::MissingWebSocketToken)?;
                self.session.connect_websocket_cancellable(
                    self.address(),
                    &token,
                    connect_timeout,
                    if cancellable_tcp {
                        poll_interval
                    } else {
                        Duration::from_millis(50)
                    },
                    &mut cancelled,
                )?
            }
        };
        self.requery_display_inventory();
        self.requery_capture_devices();
        self.requery_system_audio_devices();
        self.requery_audio_output_devices();
        self.requery_web_access();
        self.requery_screen_capture_targets();
        self.resubscribe_input_thumbnails();
        Ok(event)
    }

    /// Asks for the display inventory again after a (re)connect when the
    /// UI wanted it or it was known: it is runtime state that neither a
    /// resumed nor a re-snapshotted session carries, and displays may have
    /// changed while disconnected.
    fn requery_display_inventory(&mut self) {
        if self.wanted.display_inventory
            || self.session.client().model().display_inventory().is_some()
        {
            self.request_display_inventory();
        }
    }

    /// Asks for the capture devices again after a (re)connect when the UI
    /// wanted them or they were known: like the display inventory, they are
    /// runtime state no resumed or re-snapshotted session carries, and
    /// cameras may have been plugged in or out while disconnected.
    fn requery_capture_devices(&mut self) {
        if self.wanted.capture_devices
            || self.session.client().model().capture_inventory().is_some()
        {
            self.request_capture_devices();
        }
    }

    /// Asks for the system audio devices again after a (re)connect when the
    /// UI wanted them or they were known: devices may have come or gone
    /// while disconnected.
    /// Asks for the web gateway status again after a (re)connect when the
    /// UI wanted it: devices may have paired or a code expired meanwhile.
    fn requery_web_access(&mut self) {
        if self.wanted.web_access || self.session.client().model().web_access().is_some() {
            self.request_web_access(fm_protocol::WebAccessAction::Status);
        }
    }

    fn requery_system_audio_devices(&mut self) {
        if self.wanted.system_audio_devices
            || self
                .session
                .client()
                .model()
                .system_audio_inventory()
                .is_some()
        {
            self.request_system_audio_devices();
        }
    }

    /// Asks for the headphone output devices again after a (re)connect when
    /// the UI wanted them or they were known: devices may have been plugged
    /// in or out while disconnected.
    fn requery_audio_output_devices(&mut self) {
        if self.wanted.audio_output_devices
            || self
                .session
                .client()
                .model()
                .audio_output_inventory()
                .is_some()
        {
            self.request_audio_output_devices();
        }
    }

    /// Asks for the capture targets again after a (re)connect when the UI
    /// wanted them or they were known: windows open and close while
    /// disconnected.
    fn requery_screen_capture_targets(&mut self) {
        if self.wanted.screen_capture_targets
            || self
                .session
                .client()
                .model()
                .screen_capture_inventory()
                .is_some()
        {
            self.request_screen_capture_targets();
        }
    }

    /// Reconnects only after the caller reports that the client-selected backoff elapsed.
    /// If the owned daemon has exited, one bounded restart is performed first.
    ///
    /// # Errors
    ///
    /// Rejects insufficient elapsed backoff and propagates restart/session errors.
    pub fn reconnect(
        &mut self,
        elapsed_backoff: Duration,
        connect_timeout: Duration,
    ) -> Result<SessionEvent, StudioError> {
        if let Some(backoff) = self.session.reconnect_backoff() {
            let required = Duration::from_millis(backoff.delay_ms);
            if elapsed_backoff < required {
                return Err(StudioError::BackoffNotElapsed {
                    required,
                    supplied: elapsed_backoff,
                });
            }
        }
        if let Some(supervisor) = &mut self.supervisor
            && matches!(supervisor.poll()?, SupervisorState::Exited { .. })
        {
            self.address = supervisor.restart()?.address;
        }
        self.connect(connect_timeout)
    }

    /// Reconnects after backoff while polling a caller-owned cancellation source.
    ///
    /// # Errors
    ///
    /// Rejects insufficient elapsed backoff and propagates restart/session errors.
    pub fn reconnect_cancellable(
        &mut self,
        elapsed_backoff: Duration,
        connect_timeout: Duration,
        poll_interval: Duration,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<SessionEvent, StudioError> {
        if let Some(backoff) = self.session.reconnect_backoff() {
            let required = Duration::from_millis(backoff.delay_ms);
            if elapsed_backoff < required {
                return Err(StudioError::BackoffNotElapsed {
                    required,
                    supplied: elapsed_backoff,
                });
            }
        }
        if let Some(supervisor) = &mut self.supervisor
            && matches!(supervisor.poll()?, SupervisorState::Exited { .. })
        {
            self.address = supervisor
                .restart_cancellable(poll_interval, &mut cancelled)?
                .address;
        }
        self.connect_cancellable(connect_timeout, poll_interval, cancelled)
    }

    /// Explicitly restarts the owned daemon after disconnecting the session.
    /// The caller decides when this bounded restart is appropriate.
    ///
    /// # Errors
    ///
    /// Returns an error for existing mode, exhausted restart policy, or process/readiness failure.
    pub fn restart_daemon(&mut self) -> Result<ReadinessRecord, StudioError> {
        self.session.disconnect();
        let readiness = self
            .supervisor
            .as_mut()
            .ok_or(StudioError::NoSupervisedDaemon)?
            .restart()?;
        self.address = readiness.address;
        Ok(readiness)
    }

    /// Queues a durable command in the bounded client queue.
    ///
    /// # Errors
    ///
    /// Propagates client state, capacity, and idempotency errors.
    pub fn queue_command(
        &mut self,
        payload: CommandPayload,
        idempotency_key: impl Into<String>,
        expected_revision: Option<u64>,
        deadline_ms: Option<u64>,
    ) -> Result<CommandMessage, StudioError> {
        Ok(self
            .session
            .queue_command(payload, idempotency_key, expected_revision, deadline_ms)?)
    }

    /// Sends all currently queued commands and heartbeats.
    ///
    /// # Errors
    ///
    /// Propagates transport and codec errors.
    pub fn flush(&mut self) -> Result<usize, StudioError> {
        Ok(self.session.flush()?)
    }

    /// Sends queued records while polling writes for cancellation.
    ///
    /// # Errors
    ///
    /// Propagates transport, codec, and cancellation errors.
    pub fn flush_cancellable(
        &mut self,
        poll_interval: Duration,
        cancelled: impl FnMut() -> bool,
    ) -> Result<usize, StudioError> {
        Ok(self.session.flush_cancellable(poll_interval, cancelled)?)
    }

    /// Queues and immediately flushes a heartbeat using caller-supplied time.
    ///
    /// # Errors
    ///
    /// Propagates client, transport, and codec errors.
    pub fn send_heartbeat(&mut self, sent_at_ms: u64) -> Result<HeartbeatMessage, StudioError> {
        let heartbeat = self.session.queue_heartbeat(sent_at_ms)?;
        self.session.flush()?;
        Ok(heartbeat)
    }

    /// Queues a heartbeat and flushes it with cancellable writes.
    ///
    /// # Errors
    ///
    /// Propagates client, transport, codec, and cancellation errors.
    pub fn send_heartbeat_cancellable(
        &mut self,
        sent_at_ms: u64,
        poll_interval: Duration,
        cancelled: impl FnMut() -> bool,
    ) -> Result<HeartbeatMessage, StudioError> {
        let heartbeat = self.session.queue_heartbeat(sent_at_ms)?;
        self.session.flush_cancellable(poll_interval, cancelled)?;
        Ok(heartbeat)
    }

    /// Blocks for one durable event, runtime event, command result, server error, or EOF.
    ///
    /// # Errors
    ///
    /// Propagates transport, codec, and client intake errors.
    pub fn receive(&mut self) -> Result<SessionEvent, StudioError> {
        Ok(self.session.receive()?)
    }

    /// Waits for one event, returning `None` on timeout.
    ///
    /// # Errors
    ///
    /// Propagates transport, codec, and client intake errors.
    pub fn receive_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<SessionEvent>, StudioError> {
        Ok(self.session.receive_timeout(timeout)?)
    }

    /// Waits for one session event while polling a caller-owned cancellation source.
    ///
    /// # Errors
    ///
    /// Propagates transport, codec, client intake, and cancellation errors.
    pub fn receive_cancellable(
        &mut self,
        poll_interval: Duration,
        cancelled: impl FnMut() -> bool,
    ) -> Result<SessionEvent, StudioError> {
        Ok(self.session.receive_cancellable(poll_interval, cancelled)?)
    }

    /// Sends one diagnostics request and waits for its validated response.
    ///
    /// # Errors
    ///
    /// Propagates transport, codec, client intake, and cancellation errors.
    pub fn send_diagnostics_cancellable(
        &mut self,
        request_id: impl Into<String>,
        poll_interval: Duration,
        cancelled: impl FnMut() -> bool,
    ) -> Result<SessionEvent, StudioError> {
        Ok(self
            .session
            .send_diagnostics_cancellable(request_id, poll_interval, cancelled)?)
    }
}

/// Reads both recorder slots' track maps from a supervised project bundle
/// (AU-010). The bundle stores them as `recorders/<slot>.trackmap`.
#[derive(Default)]
struct LoadedRecorderTracks {
    maps: [Option<RecorderTrackMapView>; 2],
    documents: [Option<String>; 2],
    statuses: [Option<RecorderTrackStatusView>; 2],
    limits: RecorderTrackLimitsView,
    loudness: Option<RecorderTrackLoudnessView>,
    error: Option<String>,
}

fn load_record_track_views(bundle: Option<&std::path::Path>) -> LoadedRecorderTracks {
    let Some(bundle) = bundle else {
        return LoadedRecorderTracks::default();
    };
    let mut views: [Option<RecorderTrackMapView>; 2] = [None, None];
    let mut documents: [Option<String>; 2] = [None, None];
    let mut statuses: [Option<RecorderTrackStatusView>; 2] = [None, None];
    let mut error = None;
    for (index, slot) in views.iter_mut().enumerate() {
        let path = bundle
            .join("recorders")
            .join(format!("{}.trackmap", index + 1));
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(read) if read.kind() == std::io::ErrorKind::NotFound => continue,
            Err(read) => {
                error.get_or_insert_with(|| format!("recorder {} track map: {read}", index + 1));
                continue;
            }
        };
        match RecorderTrackMap::from_document(&text) {
            Ok(map) => {
                *slot = Some(track_map_view(index + 1, &map));
                documents[index] = Some(text);
            }
            Err(read) => {
                error.get_or_insert_with(|| format!("recorder {} track map: {read}", index + 1));
            }
        }
        let status_path = bundle
            .join("recorders")
            .join(format!("{}.trackstatus", index + 1));
        if let Ok(status) = std::fs::read_to_string(status_path) {
            statuses[index] = parse_track_status(&status);
        }
    }
    let limits = match std::fs::read_to_string(
        bundle
            .join("recorders")
            .join(fm_record_doc::TRACK_LIMITS_FILE_NAME),
    ) {
        Ok(text) => match TrackLimits::from_document(&text) {
            Ok(limits) => limits_view(limits),
            Err(read) => {
                error.get_or_insert_with(|| format!("recorder track limits: {read}"));
                RecorderTrackLimitsView::default()
            }
        },
        Err(_) => RecorderTrackLimitsView::default(),
    };
    let loudness = match std::fs::read_to_string(
        bundle
            .join("recorders")
            .join(fm_record_doc::TRACK_LOUDNESS_FILE_NAME),
    ) {
        Ok(text) => match fm_record_doc::decode_track_loudness(&text) {
            Ok(loudness) => Some(loudness_view(loudness)),
            Err(read) => {
                error.get_or_insert_with(|| format!("recorder track loudness: {read}"));
                None
            }
        },
        Err(_) => None,
    };
    LoadedRecorderTracks {
        maps: views,
        documents,
        statuses,
        limits,
        loudness,
        error,
    }
}

fn loudness_view(loudness: BextLoudness) -> RecorderTrackLoudnessView {
    RecorderTrackLoudnessView {
        integrated_lufs: loudness.integrated_lufs,
        range_lu: loudness.range_lu,
        max_true_peak_dbtp: loudness.max_true_peak_dbtp,
        max_momentary_lufs: loudness.max_momentary_lufs,
        max_short_term_lufs: loudness.max_short_term_lufs,
    }
}

/// Validates and atomically writes the bundle's track loudness document.
fn write_recorder_track_loudness(
    bundle: &std::path::Path,
    loudness: BextLoudness,
) -> Result<(), String> {
    let directory = bundle.join("recorders");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("recorder track loudness: {error}"))?;
    let temporary = directory.join(".loudness.trackloudness.tmp");
    std::fs::write(&temporary, fm_record_doc::encode_track_loudness(loudness))
        .map_err(|error| format!("recorder track loudness: {error}"))?;
    std::fs::rename(
        &temporary,
        directory.join(fm_record_doc::TRACK_LOUDNESS_FILE_NAME),
    )
    .map_err(|error| format!("recorder track loudness: {error}"))
}

/// Removes the bundle's track loudness document, if it has one.
fn remove_recorder_track_loudness(bundle: &std::path::Path) -> Result<(), String> {
    match std::fs::remove_file(
        bundle
            .join("recorders")
            .join(fm_record_doc::TRACK_LOUDNESS_FILE_NAME),
    ) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("recorder track loudness: {error}")),
    }
}

fn limits_view(limits: TrackLimits) -> RecorderTrackLimitsView {
    RecorderTrackLimitsView {
        max_seconds: limits.max_segment_seconds(),
        max_bytes: limits.max_segment_bytes(),
    }
}

/// Validates and atomically writes the bundle's track-file rollover limits.
fn write_recorder_track_limits(
    bundle: &std::path::Path,
    limits: TrackLimits,
) -> Result<(), String> {
    let directory = bundle.join("recorders");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("recorder track limits: {error}"))?;
    let temporary = directory.join(".limits.tracklimits.tmp");
    std::fs::write(&temporary, limits.to_document())
        .map_err(|error| format!("recorder track limits: {error}"))?;
    std::fs::rename(
        &temporary,
        directory.join(fm_record_doc::TRACK_LIMITS_FILE_NAME),
    )
    .map_err(|error| format!("recorder track limits: {error}"))
}

/// Parses the daemon's `freemix-record-track-status 1` document.
fn parse_track_status(text: &str) -> Option<RecorderTrackStatusView> {
    let mut lines = text.lines();
    if lines.next() != Some("freemix-record-track-status 1") {
        return None;
    }
    let state = match lines.next()?.strip_prefix("state=")? {
        "recording" => RecorderTrackRecordingState::Recording,
        "stopped" => RecorderTrackRecordingState::Stopped,
        "failed" => RecorderTrackRecordingState::Failed,
        "recovered" => RecorderTrackRecordingState::Recovered,
        _ => return None,
    };
    let mut files = Vec::new();
    for line in lines {
        let parts: Vec<&str> = line.split('\t').collect();
        let ["file", path, bytes, file_state] = parts.as_slice() else {
            return None;
        };
        let path = decode_hex(path)?;
        let bytes = bytes.parse().ok()?;
        let state = match *file_state {
            "open" => RecorderTrackFileState::Open,
            "closed" => RecorderTrackFileState::Closed,
            "failed" => RecorderTrackFileState::Failed,
            "recovered" => RecorderTrackFileState::Recovered,
            "lost" => RecorderTrackFileState::Lost,
            _ => return None,
        };
        files.push(RecorderTrackFileView { path, bytes, state });
    }
    Some(RecorderTrackStatusView { state, files })
}

fn decode_hex(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let mut output = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        output.push((digit(pair[0])? << 4) | digit(pair[1])?);
    }
    String::from_utf8(output).ok()
}

fn track_map_view(slot: usize, map: &RecorderTrackMap) -> RecorderTrackMapView {
    RecorderTrackMapView {
        slot: u8::try_from(slot).unwrap_or(u8::MAX),
        layout: match map.layout() {
            fm_record_doc::TrackMapLayout::Interleaved => RecorderTrackLayout::Interleaved,
            fm_record_doc::TrackMapLayout::SplitPerTrack => RecorderTrackLayout::SplitPerTrack,
        },
        tracks: map
            .tracks()
            .iter()
            .map(|track| RecorderTrackView {
                name: track.name().to_owned(),
                channels: track.layout().channel_count(),
                source_refs: track
                    .sources()
                    .iter()
                    .map(|source| RecorderTrackSource {
                        bus: match source.bus {
                            RecordBus::Master => RecorderTrackBus::Master,
                            RecordBus::Aux(bus) => RecorderTrackBus::Aux(bus.get()),
                        },
                        channel: source.channel,
                    })
                    .collect(),
                sources: track
                    .sources()
                    .iter()
                    .map(|source| match source.bus {
                        RecordBus::Master => format!("master {}", source.channel),
                        RecordBus::Aux(bus) => {
                            format!("aux {} {}", bus.letter(), source.channel)
                        }
                    })
                    .collect(),
            })
            .collect(),
        channels: map.total_channels(),
    }
}

/// The recorder track documents' modification stamps, or all `None` when
/// Studio has no local bundle.
fn record_track_stamp(bundle: Option<&Path>) -> RecordTrackStamp {
    let Some(bundle) = bundle else {
        return RecordTrackStamp::default();
    };
    let directory = bundle.join("recorders");
    let stamp = |name: &str| {
        let path = directory.join(name);
        std::fs::metadata(path)
            .ok()
            .and_then(|metadata| metadata.modified().ok().map(|at| (at, metadata.len())))
    };
    RecordTrackStamp {
        maps: [stamp("1.trackmap"), stamp("2.trackmap")],
        limits: stamp(fm_record_doc::TRACK_LIMITS_FILE_NAME),
        loudness: stamp(fm_record_doc::TRACK_LOUDNESS_FILE_NAME),
    }
}

/// Reloads every recorder track view when the bundle's documents changed
/// since `stamp`; `None` when nothing changed.
fn reload_changed_record_track_views(
    bundle: Option<&Path>,
    stamp: &mut RecordTrackStamp,
) -> Option<LoadedRecorderTracks> {
    let current = record_track_stamp(bundle);
    if current == *stamp {
        return None;
    }
    *stamp = current;
    Some(load_record_track_views(bundle))
}

/// Validates `document` and writes it atomically as slot `index`'s track map.
fn write_recorder_track_map(
    bundle: &std::path::Path,
    index: usize,
    document: &str,
) -> Result<RecorderTrackMap, String> {
    let map = RecorderTrackMap::from_document(document)
        .map_err(|error| format!("recorder {} track map: {error}", index + 1))?;
    let directory = bundle.join("recorders");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("recorder {} track map: {error}", index + 1))?;
    let path = directory.join(format!("{}.trackmap", index + 1));
    let temporary = directory.join(format!(".{}.trackmap.tmp", index + 1));
    std::fs::write(&temporary, document)
        .map_err(|error| format!("recorder {} track map: {error}", index + 1))?;
    std::fs::rename(&temporary, &path)
        .map_err(|error| format!("recorder {} track map: {error}", index + 1))?;
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_status_parses_live_files() {
        let text = "freemix-record-track-status 1\nstate=recording\n\
                    file\t2f746d702f70726f6772616d2e747261636b732e776176\t1234\topen\n";
        let status = parse_track_status(text).unwrap();
        assert_eq!(status.state, RecorderTrackRecordingState::Recording);
        assert_eq!(status.files.len(), 1);
        assert_eq!(status.files[0].path, "/tmp/program.tracks.wav");
        assert_eq!(status.files[0].bytes, 1234);
        assert_eq!(status.files[0].state, RecorderTrackFileState::Open);
        assert!(parse_track_status("state=recording\n").is_none());
    }

    #[test]
    fn saving_track_limits_writes_the_canonical_document() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("show.freemix");
        write_recorder_track_limits(&bundle, TrackLimits::new(Some(600), None).unwrap()).unwrap();
        let path = bundle.join("recorders/limits.tracklimits");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "freemix-record-track-limits 1\nmax-seconds=600\n"
        );
        let loaded = load_record_track_views(Some(&bundle));
        assert!(loaded.error.is_none(), "{:?}", loaded.error);
        assert_eq!(loaded.limits.max_seconds, Some(600));
        assert_eq!(loaded.limits.max_bytes, None);
        assert!(TrackLimits::new(Some(0), None).is_err());
        assert!(!bundle.join("recorders/.limits.tracklimits.tmp").exists());
    }

    #[test]
    fn saving_track_loudness_publishes_and_removes_the_document() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("show.freemix");
        let loudness = BextLoudness {
            integrated_lufs: -2300,
            range_lu: 750,
            max_true_peak_dbtp: -120,
            max_momentary_lufs: -2250,
            max_short_term_lufs: -2310,
        };
        write_recorder_track_loudness(&bundle, loudness).unwrap();
        let path = bundle.join("recorders/loudness.trackloudness");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "freemix-record-track-loudness 1\n\
             integrated=-23.00\n\
             range=7.50\n\
             true-peak=-1.20\n\
             momentary=-22.50\n\
             short-term=-23.10\n"
        );
        assert_eq!(
            load_record_track_views(Some(&bundle)).loudness,
            Some(loudness_view(loudness))
        );

        std::fs::write(&path, "not loudness").unwrap();
        let loaded = load_record_track_views(Some(&bundle));
        assert!(loaded.loudness.is_none());
        assert!(
            loaded
                .error
                .as_deref()
                .is_some_and(|error| error.contains("loudness")),
            "{:?}",
            loaded.error
        );

        remove_recorder_track_loudness(&bundle).unwrap();
        assert!(!path.exists());
        remove_recorder_track_loudness(&bundle).unwrap();
    }

    #[test]
    fn an_external_track_edit_is_reloaded_once() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("show.freemix");
        let mut stamp = RecordTrackStamp::default();
        assert!(reload_changed_record_track_views(Some(&bundle), &mut stamp).is_none());

        write_recorder_track_map(&bundle, 0, &RecorderTrackMap::master_stereo().to_document())
            .unwrap();
        let first = reload_changed_record_track_views(Some(&bundle), &mut stamp).unwrap();
        assert_eq!(first.maps[0].as_ref().unwrap().tracks[0].name, "Master");
        assert!(reload_changed_record_track_views(Some(&bundle), &mut stamp).is_none());

        let edited = RecorderTrackMap::new(
            vec![fm_record_doc::RecordTrack::mono(
                "Host",
                fm_record_doc::TrackSource::master(0),
            )],
            fm_record_doc::BusInventory::new(vec![(RecordBus::Master, 1)]).unwrap(),
        )
        .unwrap();
        std::fs::write(bundle.join("recorders/1.trackmap"), edited.to_document()).unwrap();
        let second = reload_changed_record_track_views(Some(&bundle), &mut stamp).unwrap();
        assert_eq!(second.maps[0].as_ref().unwrap().tracks[0].name, "Host");
        assert!(reload_changed_record_track_views(Some(&bundle), &mut stamp).is_none());

        write_recorder_track_limits(&bundle, TrackLimits::new(Some(30), Some(1 << 20)).unwrap())
            .unwrap();
        let third = reload_changed_record_track_views(Some(&bundle), &mut stamp).unwrap();
        assert_eq!(
            third.limits,
            RecorderTrackLimitsView {
                max_seconds: Some(30),
                max_bytes: Some(1 << 20),
            }
        );
        assert!(reload_changed_record_track_views(Some(&bundle), &mut stamp).is_none());

        let loudness = BextLoudness {
            integrated_lufs: -2300,
            range_lu: 750,
            max_true_peak_dbtp: -120,
            max_momentary_lufs: -2250,
            max_short_term_lufs: -2310,
        };
        write_recorder_track_loudness(&bundle, loudness).unwrap();
        let fourth = reload_changed_record_track_views(Some(&bundle), &mut stamp).unwrap();
        assert_eq!(fourth.loudness, Some(loudness_view(loudness)));
        assert!(reload_changed_record_track_views(Some(&bundle), &mut stamp).is_none());
    }

    #[test]
    fn saving_a_bundle_track_map_validates_before_replacing() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("show.freemix");
        let original = RecorderTrackMap::master_stereo().to_document();
        write_recorder_track_map(&bundle, 0, &original).unwrap();
        let path = bundle.join("recorders/1.trackmap");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        let error = write_recorder_track_map(&bundle, 0, "not a map").unwrap_err();
        assert!(error.contains("track map"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(!bundle.join("recorders/.1.trackmap.tmp").exists());
    }

    #[test]
    fn bundle_track_maps_become_console_views() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("show.freemix");
        std::fs::create_dir_all(bundle.join("recorders")).unwrap();
        let map = RecorderTrackMap::new(
            vec![
                fm_record_doc::RecordTrack::stereo(
                    "Program",
                    fm_record_doc::TrackSource::master(0),
                    fm_record_doc::TrackSource::master(1),
                ),
                fm_record_doc::RecordTrack::mono(
                    "Bus A",
                    fm_record_doc::TrackSource::new(
                        RecordBus::Aux(fm_types::audio_bus::AuxBusNumber::new(1).unwrap()),
                        2,
                    ),
                ),
            ],
            fm_record_doc::BusInventory::new(vec![
                (RecordBus::Master, 2),
                (
                    RecordBus::Aux(fm_types::audio_bus::AuxBusNumber::new(1).unwrap()),
                    4,
                ),
            ])
            .unwrap(),
        )
        .unwrap()
        .with_layout(fm_record_doc::TrackMapLayout::SplitPerTrack);
        std::fs::write(bundle.join("recorders/1.trackmap"), map.to_document()).unwrap();
        std::fs::write(
            bundle.join("recorders/1.trackstatus"),
            "freemix-record-track-status 1\nstate=recording\n\
             file\t2f746d702f73686f772e747261636b732e776176\t4096\topen\n",
        )
        .unwrap();
        let loaded = load_record_track_views(Some(&bundle));
        assert!(loaded.error.is_none(), "{:?}", loaded.error);
        let view = loaded.maps[0].as_ref().unwrap();
        assert_eq!(view.slot, 1);
        assert_eq!(view.layout, RecorderTrackLayout::SplitPerTrack);
        assert_eq!(view.channels, 3);
        assert_eq!(view.tracks[0].name, "Program");
        assert_eq!(view.tracks[0].sources, ["master 0", "master 1"]);
        assert_eq!(view.tracks[1].sources, ["aux A 2"]);
        assert!(loaded.maps[1].is_none());
        assert_eq!(
            loaded.documents[0].as_deref(),
            Some(map.to_document().as_str())
        );
        assert!(loaded.documents[1].is_none());
        let status = loaded.statuses[0].as_ref().unwrap();
        assert_eq!(status.state, RecorderTrackRecordingState::Recording);
        assert_eq!(status.files[0].path, "/tmp/show.tracks.wav");
        assert_eq!(status.files[0].bytes, 4_096);
        assert!(loaded.statuses[1].is_none());
        assert_eq!(loaded.limits, RecorderTrackLimitsView::default());
        assert!(loaded.loudness.is_none());
        assert!(load_record_track_views(None).error.is_none());
    }
}
