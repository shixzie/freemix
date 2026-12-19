use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use fm_protocol::{
    AudioMetersMessage, CURRENT_PROTOCOL_VERSION, CodecError, CommandPayload, CommandResult,
    DiagnosticsRequest, DiagnosticsResponse, DurableGap, ErrorMessage, EventMessage,
    HandshakeOutcome, HeartbeatAcknowledgementMessage, InputThumbnailImage, InputThumbnailMessage,
    LineDecoder, MonitorFrameAssembler, MonitorFrameMessage, MonitorImage, MonitorTap,
    MultiviewFrameAssembler, MultiviewFrameImage, MultiviewFrameMessage, MultiviewFrameRequest,
    ProjectBundleRequest, ProjectRecoveryRequest, ProjectSwitchKind, ProjectSwitchRequest,
    RecorderStatusMessage, ReplayPreviewImage, ReplayPreviewRequest, RuntimeEventMessage,
    ScenePreviewImage, ScenePreviewRequest, ScopeReportMessage, SourceSyncStatusMessage,
    StreamStatusMessage, TitlePreviewAssembler, TitlePreviewFrameMessage, TitlePreviewImage,
    TitlePreviewRequest, WireInputId, WireMessage, decode_input_thumbnail, encode_line,
};

#[cfg(feature = "std-websocket")]
use crate::ws::{WebSocketConnection, WebSocketReceiveError, validate as validate_websocket};
use crate::{Client, ClientError, Intake, Outbound, ReconnectBackoff, SyncMode};

const READ_BUFFER_BYTES: usize = 8 * 1024;

#[derive(Debug)]
struct ReceiveStatus {
    message: Option<WireMessage>,
    timed_out: bool,
}

struct PollCancellation<'a> {
    interval: Duration,
    cancelled: &'a mut dyn FnMut() -> bool,
}

/// An error from the raw newline-delimited TCP connection.
#[derive(Debug)]
pub enum TcpConnectionError {
    Io(io::Error),
    Codec(CodecError),
    #[cfg(feature = "std-websocket")]
    WebSocket(&'static str),
}

impl fmt::Display for TcpConnectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(formatter),
            Self::Codec(error) => error.fmt(formatter),
            #[cfg(feature = "std-websocket")]
            Self::WebSocket(error) => formatter.write_str(error),
        }
    }
}

impl std::error::Error for TcpConnectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Codec(error) => Some(error),
            #[cfg(feature = "std-websocket")]
            Self::WebSocket(_) => None,
        }
    }
}

impl From<io::Error> for TcpConnectionError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<CodecError> for TcpConnectionError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

/// A synchronous raw-TCP connection with separate socket handles for reads and
/// writes. Decoding is bounded by `fm_protocol`'s line and batch limits.
#[derive(Debug)]
pub struct TcpConnection {
    reader: TcpStream,
    writer: TcpStream,
    decoder: LineDecoder,
    decoded: VecDeque<WireMessage>,
}

impl TcpConnection {
    /// Connects to one concrete address within the supplied timeout.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the connection or socket setup fails.
    pub fn connect(
        address: SocketAddr,
        connect_timeout: Duration,
    ) -> Result<Self, TcpConnectionError> {
        let reader = TcpStream::connect_timeout(&address, connect_timeout)?;
        Self::from_stream(reader)
    }

    fn connect_cancellable(
        address: SocketAddr,
        connect_timeout: Duration,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<Option<Self>, TcpConnectionError> {
        Self::connect_cancellable_with(connect_timeout, cancelled, |timeout| {
            TcpStream::connect_timeout(&address, timeout)
        })
    }

    fn connect_cancellable_with(
        connect_timeout: Duration,
        cancelled: &mut impl FnMut() -> bool,
        connect: impl FnOnce(Duration) -> io::Result<TcpStream>,
    ) -> Result<Option<Self>, TcpConnectionError> {
        if cancelled() {
            return Ok(None);
        }
        let result = connect(connect_timeout);
        if cancelled() {
            if let Ok(stream) = result {
                let _ = stream.shutdown(Shutdown::Both);
            }
            return Ok(None);
        }
        Self::from_stream(result?).map(Some)
    }

    fn from_stream(reader: TcpStream) -> Result<Self, TcpConnectionError> {
        reader.set_nodelay(true)?;
        let writer = reader.try_clone()?;
        Ok(Self {
            reader,
            writer,
            decoder: LineDecoder::new(),
            decoded: VecDeque::new(),
        })
    }

    /// Returns the connected peer address.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the peer address is unavailable.
    pub fn peer_addr(&self) -> Result<SocketAddr, TcpConnectionError> {
        Ok(self.reader.peer_addr()?)
    }

    /// Writes one current protocol record.
    ///
    /// # Errors
    ///
    /// Returns a codec error for an unencodable record or an I/O error when
    /// writing fails.
    pub fn send(&mut self, message: &WireMessage) -> Result<(), TcpConnectionError> {
        let encoded = encode_line(message)?;
        self.writer.set_write_timeout(None)?;
        self.writer.write_all(encoded.as_bytes())?;
        Ok(())
    }

    fn send_cancellable(
        &mut self,
        message: &WireMessage,
        wait: &mut PollCancellation<'_>,
    ) -> Result<bool, TcpConnectionError> {
        let encoded = encode_line(message)?;
        self.write_all_cancellable(encoded.as_bytes(), wait)
    }

    /// Flushes records previously written with [`Self::send`].
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the socket cannot be flushed.
    pub fn flush(&mut self) -> Result<(), TcpConnectionError> {
        self.writer.set_write_timeout(None)?;
        self.writer.flush()?;
        Ok(())
    }

    fn flush_cancellable(
        &mut self,
        wait: &mut PollCancellation<'_>,
    ) -> Result<bool, TcpConnectionError> {
        let result = loop {
            if (wait.cancelled)() {
                break Ok(false);
            }
            self.writer
                .set_write_timeout(Some(nonzero_interval(wait.interval)))?;
            match self.writer.flush() {
                Ok(()) => break Ok(true),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => break Err(error.into()),
            }
        };
        self.reset_write_timeout(result)
    }

    fn write_all_cancellable(
        &mut self,
        bytes: &[u8],
        wait: &mut PollCancellation<'_>,
    ) -> Result<bool, TcpConnectionError> {
        let mut written = 0;
        let result = loop {
            if (wait.cancelled)() {
                break Ok(false);
            }
            self.writer
                .set_write_timeout(Some(nonzero_interval(wait.interval)))?;
            match self.writer.write(&bytes[written..]) {
                Ok(0) => break Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(count) => {
                    written += count;
                    if written == bytes.len() {
                        break Ok(true);
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => break Err(error.into()),
            }
        };
        self.reset_write_timeout(result)
    }

    fn reset_write_timeout<T>(
        &self,
        result: Result<T, TcpConnectionError>,
    ) -> Result<T, TcpConnectionError> {
        let reset = self.writer.set_write_timeout(None);
        match (result, reset) {
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error.into()),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    /// Reads one decoded message, or `None` for a clean EOF.
    ///
    /// # Errors
    ///
    /// Returns an I/O error for a socket failure or a codec error for an
    /// invalid, oversized, or incomplete protocol record.
    pub fn receive(&mut self) -> Result<Option<WireMessage>, TcpConnectionError> {
        self.reader.set_read_timeout(None)?;
        let status = self.receive_until(None)?;
        debug_assert!(!status.timed_out, "blocking receive cannot time out");
        Ok(status.message)
    }

    fn receive_timeout(&mut self, timeout: Duration) -> Result<ReceiveStatus, TcpConnectionError> {
        let deadline = Instant::now().checked_add(timeout).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "TCP receive timeout is too large",
            )
        })?;
        let result = self.receive_until(Some(deadline));
        let reset = self.reader.set_read_timeout(None);
        match (result, reset) {
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error.into()),
            (Ok(status), Ok(())) => Ok(status),
        }
    }

    fn receive_until(
        &mut self,
        deadline: Option<Instant>,
    ) -> Result<ReceiveStatus, TcpConnectionError> {
        loop {
            if let Some(message) = self.decoded.pop_front() {
                return Ok(ReceiveStatus {
                    message: Some(message),
                    timed_out: false,
                });
            }

            if let Some(deadline) = deadline {
                let timeout = deadline.saturating_duration_since(Instant::now());
                if timeout.is_zero() {
                    return Ok(ReceiveStatus {
                        message: None,
                        timed_out: true,
                    });
                }
                self.reader.set_read_timeout(Some(timeout))?;
            }

            let mut buffer = [0_u8; READ_BUFFER_BYTES];
            let read = match self.reader.read(&mut buffer) {
                Ok(read) => read,
                Err(error)
                    if deadline.is_some()
                        && matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                {
                    return Ok(ReceiveStatus {
                        message: None,
                        timed_out: true,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            };
            if read == 0 {
                let decoder = std::mem::take(&mut self.decoder);
                decoder.finish()?;
                return Ok(ReceiveStatus {
                    message: None,
                    timed_out: false,
                });
            }
            self.decoded.extend(self.decoder.push(&buffer[..read])?);
        }
    }

    fn shutdown(&self) {
        let _ = self.reader.shutdown(Shutdown::Both);
    }
}

/// Why an established or attempted TCP connection ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisconnectCause {
    Eof,
    ServerShutdown,
    Io(io::ErrorKind),
}

/// A state-bearing record received from an established session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionEvent {
    Connected {
        mode: SyncMode,
    },
    Event {
        event: EventMessage,
        intake: Intake,
    },
    RuntimeEvent {
        event: RuntimeEventMessage,
        intake: Intake,
    },
    CommandResult {
        result: CommandResult,
        intake: Intake,
    },
    HeartbeatAcknowledged {
        acknowledgement: HeartbeatAcknowledgementMessage,
    },
    AudioMeters {
        meters: AudioMetersMessage,
    },
    /// Every title input's animation phase (Protocol 2.90), lossy.
    TitlePhases {
        phases: fm_protocol::TitlePhasesMessage,
    },
    StreamStatus {
        status: StreamStatusMessage,
    },
    /// The realized recorder slots (Protocol 2.66).
    RecorderStatus {
        status: RecorderStatusMessage,
    },
    /// The replay recording, events, and players (OR-012); the latest is
    /// retained in [`TcpSession::latest_replay_status`].
    ReplayStatus {
        status: Box<fm_protocol::ReplayStatusMessage>,
    },
    /// The highlight reels and their export jobs (OR-013); the latest is
    /// retained in [`TcpSession::latest_reel_status`].
    ReelStatus(Box<fm_protocol::ReelStatusMessage>),
    /// One target's plugin chain and the daemon's installed plugins (2.129,
    /// AU-006); the latest is retained in
    /// [`TcpSession::latest_audio_plugin_status`].
    AudioPluginStatus {
        status: Box<fm_protocol::AudioPluginStatusMessage>,
    },
    /// Every running live source's drift loop (Protocol 2.76); the latest
    /// is retained in [`TcpSession::latest_source_sync_status`].
    SourceSyncStatus {
        status: SourceSyncStatusMessage,
    },
    /// The daemon's utilization and alerts (Protocol 2.100); the latest is
    /// retained in [`TcpSession::latest_health_status`].
    HealthStatus {
        status: fm_protocol::HealthStatusMessage,
    },
    /// The latest scope monitor analysis telemetry (SW-010, Protocol
    /// 2.193); latest-wins, retained in [`TcpSession::latest_scope_report`].
    ScopeReport {
        report: ScopeReportMessage,
    },
    /// The served project's autosave and startup-recovery state (RC-012,
    /// Protocol 2.188), sent after each connection's initial sync.
    ProjectRecoveryStatus {
        status: fm_protocol::ProjectRecoveryStatusMessage,
    },
    /// The daemon answered one on-demand project recovery operation (RC-012,
    /// Protocol 2.189); the response carries the resulting status and
    /// generation or saved revision.
    ProjectRecoveryResponse {
        response: fm_protocol::ProjectRecoveryResponse,
    },
    /// The daemon answered one remote project bundle file operation (RC-012,
    /// Protocol 2.190).
    ProjectBundleResponse {
        response: fm_protocol::ProjectBundleResponse,
    },
    /// The daemon accepted a staged project switch (RC-012, Protocol 2.191)
    /// and will shut down cleanly; the transport entered reconnect backoff
    /// and the next handshake expects the returned target identity and a
    /// fresh snapshot.
    ProjectSwitchAccepted {
        response: fm_protocol::ProjectSwitchResponse,
        backoff: Box<crate::ReconnectBackoff>,
    },
    /// One valid `monitor_frame` part arrived for `tap`. When `complete` is
    /// `true` it finished its group and the decoded image is available from
    /// [`TcpSession::latest_monitor_frame`]; pixels are never carried here.
    MonitorFrame {
        tap: MonitorTap,
        complete: bool,
    },
    DiagnosticsResponse {
        response: DiagnosticsResponse,
    },
    /// The daemon answered one production-clock control request (SW-013,
    /// Protocol 2.150). An accepted answer carries the clock's reading
    /// afterwards; a refusal carries the typed error.
    ClockControlResponse {
        response: fm_protocol::ClockControlResponse,
    },
    /// The daemon answered one frozen-still export request (SW-016,
    /// Protocol 2.164).
    FrozenStillResponse {
        response: fm_protocol::FrozenStillResponse,
    },
    /// The daemon answered one alias-effect read (IN-024, Protocol 2.168).
    AliasEffectsResponse {
        response: fm_protocol::AliasEffectsResponse,
    },
    /// The daemon answered one title data-binding preview state read (GX-005,
    /// Protocol 2.175).
    TitlePreviewStateResponse {
        response: fm_protocol::TitlePreviewStateResponse,
    },
    /// The daemon answered one title row-cursor request (GX-005, Protocol
    /// 2.183).
    TitleRowCursorResponse {
        response: fm_protocol::TitleRowCursorResponse,
    },
    /// The daemon answered one scoreboard state read (GX-003, Protocol
    /// 2.176).
    ScoreboardStateResponse {
        response: fm_protocol::ScoreboardStateResponse,
    },
    /// The daemon answered one crawl state read (GX-003, Protocol 2.175).
    CrawlStateResponse {
        response: fm_protocol::CrawlStateResponse,
    },
    /// The daemon answered one multiview state request (SW-011, Protocol 2.182).
    MultiviewResponse {
        response: fm_protocol::MultiviewResponse,
    },
    /// The daemon answered a display inventory request (Protocol 2.42).
    /// The inventory is also in the replicated model.
    DisplayInventory {
        message: fm_protocol::DisplayInventoryMessage,
    },
    /// The daemon answered a capture devices request (Protocol 2.47). The
    /// inventory is also in the replicated model.
    CaptureDevices {
        message: fm_protocol::CaptureDevicesMessage,
    },
    /// The daemon answered a system audio devices request (Protocol 2.68).
    /// The list is also in the replicated model.
    SystemAudioDevices {
        message: fm_protocol::SystemAudioDevicesMessage,
    },
    /// The daemon answered an audio output devices request (Protocol
    /// 2.102). The list is also in the replicated model.
    AudioOutputDevices {
        message: fm_protocol::AudioOutputDevicesMessage,
    },
    /// The daemon answered a web access request (Protocol 2.71). The
    /// answer is also in the replicated model.
    WebAccess {
        message: fm_protocol::WebAccessMessage,
    },
    /// The daemon answered a slideshow listing request (IN-009). The
    /// window is also in the replicated model.
    SlideshowSlides {
        message: fm_protocol::SlideshowSlidesMessage,
    },
    /// The daemon answered a `paged_page_request` (IN-014): one page's
    /// presenter notes or thumbnail.
    PagedPage {
        message: fm_protocol::PagedPageMessage,
    },
    /// The daemon answered a screen capture targets request (IN-011). The
    /// list is also in the replicated model.
    ScreenCaptureTargets {
        message: fm_protocol::ScreenCaptureTargetsMessage,
    },
    /// One valid input thumbnail arrived for `input` (Protocol 2.59); the
    /// decoded image is available from
    /// [`TcpSession::latest_input_thumbnails`].
    InputThumbnail {
        input: WireInputId,
    },
    /// One valid `title_preview_frame` part arrived for `request_id`. When
    /// `complete` is `true` it finished its group and the decoded image is
    /// available from [`TcpSession::latest_title_preview`].
    TitlePreview {
        request_id: String,
        complete: bool,
    },
    /// One valid `scene_preview_frame` part arrived for `request_id`
    /// (Protocol 2.32). When `complete` is `true` it finished its group and
    /// the decoded image is available from
    /// [`TcpSession::latest_scene_preview`].
    ScenePreview {
        request_id: String,
        complete: bool,
    },
    /// One valid `replay_preview_frame` part arrived for `request_id`
    /// (OR-014). When `complete` is `true` it finished its group and the
    /// decoded image is available from [`TcpSession::latest_replay_preview`].
    ReplayPreview {
        request_id: String,
        complete: bool,
    },
    /// One valid `multiview_frame` part arrived for `request_id` in `slot`
    /// (SW-011, Protocol 2.184). When `complete` is `true` it finished its
    /// group and the decoded image is available from
    /// [`TcpSession::latest_multiview_frame`].
    MultiviewFrame {
        request_id: String,
        slot: u8,
        complete: bool,
    },
    DurableGap {
        gap: DurableGap,
    },
    ServerError(ErrorMessage),
    Disconnected {
        cause: DisconnectCause,
        backoff: ReconnectBackoff,
    },
}

/// Session setup, protocol, or transport failure.
#[derive(Debug)]
pub enum TcpSessionError {
    Client(ClientError),
    ResyncRequired(Box<ClientError>),
    Codec(CodecError),
    Disconnected {
        cause: DisconnectCause,
        backoff: ReconnectBackoff,
    },
    ExpectedHandshake,
    UnexpectedMessage,
    NotConnected,
    AlreadyConnected,
    Cancelled {
        backoff: ReconnectBackoff,
    },
}

impl fmt::Display for TcpSessionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Client(error) => error.fmt(formatter),
            Self::ResyncRequired(error) => error.fmt(formatter),
            Self::Codec(error) => error.fmt(formatter),
            Self::Disconnected { cause, backoff } => write!(
                formatter,
                "TCP session disconnected ({cause:?}); reconnect attempt {} after {} ms",
                backoff.attempt, backoff.delay_ms
            ),
            Self::ExpectedHandshake => {
                formatter.write_str("first server record must be handshake_response")
            }
            Self::UnexpectedMessage => formatter.write_str("unexpected TCP session message"),
            Self::NotConnected => formatter.write_str("TCP session is not connected"),
            Self::AlreadyConnected => formatter.write_str("TCP session is already connected"),
            Self::Cancelled { backoff } => write!(
                formatter,
                "TCP session wait cancelled; reconnect attempt {} after {} ms",
                backoff.attempt, backoff.delay_ms
            ),
        }
    }
}

impl std::error::Error for TcpSessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Client(error) => Some(error),
            Self::ResyncRequired(error) => Some(error.as_ref()),
            Self::Codec(error) => Some(error),
            Self::Disconnected { .. }
            | Self::ExpectedHandshake
            | Self::UnexpectedMessage
            | Self::NotConnected
            | Self::AlreadyConnected
            | Self::Cancelled { .. } => None,
        }
    }
}

impl From<ClientError> for TcpSessionError {
    fn from(value: ClientError) -> Self {
        Self::Client(value)
    }
}

/// A bounded synchronous freemixd session. It owns the transport-independent
/// client and only exists when the opt-in `std-tcp` feature is enabled.
#[derive(Debug)]
pub struct TcpSession {
    client: Client,
    connection: Option<Transport>,
    sent_commands: VecDeque<String>,
    pending_diagnostics: Option<String>,
    /// The production-clock control request IDs awaiting an answer.
    pending_clock_requests: VecDeque<String>,
    /// The frozen-still request IDs awaiting an answer.
    pending_frozen_stills: VecDeque<String>,
    /// The alias-effect request IDs awaiting an answer.
    pending_alias_effects: VecDeque<String>,
    /// The title data-binding preview state request IDs awaiting an answer.
    pending_title_previews: VecDeque<String>,
    /// The title row-cursor request IDs awaiting an answer.
    pending_title_row_cursors: VecDeque<String>,
    /// The scoreboard state request IDs awaiting an answer.
    pending_scoreboards: VecDeque<String>,
    /// The crawl state request IDs awaiting an answer.
    pending_crawls: VecDeque<String>,
    /// The multiview state request IDs awaiting an answer.
    pending_multiviews: VecDeque<String>,
    /// The on-demand project recovery request IDs awaiting an answer.
    pending_project_recovery: VecDeque<String>,
    /// The remote project bundle request IDs awaiting an answer.
    pending_project_bundles: VecDeque<String>,
    /// The project switch request IDs and kinds awaiting an answer.
    pending_project_switches: VecDeque<(String, ProjectSwitchKind)>,
    last_audio_meter_sequence: Option<u64>,
    latest_audio_meters: Option<AudioMetersMessage>,
    last_stream_status_sequence: Option<u64>,
    latest_stream_status: Option<StreamStatusMessage>,
    last_recorder_status_sequence: Option<u64>,
    latest_recorder_status: Option<RecorderStatusMessage>,
    /// The latest `replay_status` (OR-012).
    latest_replay_status: Option<Box<fm_protocol::ReplayStatusMessage>>,
    /// The latest `reel_status` (OR-013).
    latest_reel_status: Option<Box<fm_protocol::ReelStatusMessage>>,
    /// The latest `audio_plugin_status` (2.129, AU-006).
    latest_audio_plugin_status: Option<Box<fm_protocol::AudioPluginStatusMessage>>,
    /// The latest `title_phases` (Protocol 2.90).
    latest_title_phases: Option<fm_protocol::TitlePhasesMessage>,
    last_source_sync_sequence: Option<u64>,
    latest_source_sync_status: Option<SourceSyncStatusMessage>,
    last_health_sequence: Option<u64>,
    latest_health_status: Option<fm_protocol::HealthStatusMessage>,
    last_scope_report_sequence: Option<u64>,
    latest_scope_report: Option<ScopeReportMessage>,
    /// The latest `project_recovery_status` (RC-012, Protocol 2.188).
    latest_project_recovery: Option<fm_protocol::ProjectRecoveryStatusMessage>,
    /// Last completed monitor frame sequence per [`MonitorTap::index`].
    monitor_sequences: [Option<u64>; 2],
    monitor_assemblers: [MonitorFrameAssembler; 2],
    latest_monitor: [Option<(MonitorImage, Instant)>; 2],
    title_preview_assembler: TitlePreviewAssembler,
    latest_title_preview: Option<(TitlePreviewImage, Instant)>,
    scene_preview_assembler: TitlePreviewAssembler,
    latest_scene_preview: Option<(ScenePreviewImage, Instant)>,
    replay_preview_assembler: TitlePreviewAssembler,
    latest_replay_preview: Option<(ReplayPreviewImage, Instant)>,
    multiview_assembler: MultiviewFrameAssembler,
    latest_multiview_frames: [Option<(MultiviewFrameImage, Instant)>; 2],
    /// The latest decoded thumbnail per input and when it arrived
    /// (Protocol 2.59), at most [`MAX_RETAINED_INPUT_THUMBNAILS`].
    latest_input_thumbnails: BTreeMap<WireInputId, (InputThumbnailImage, Instant)>,
    /// The latest picture of each media list item (IN-006, Protocol
    /// 2.80), by list input and item, at most
    /// [`MAX_RETAINED_ITEM_THUMBNAILS`].
    latest_item_thumbnails: BTreeMap<(WireInputId, u32), (InputThumbnailImage, Instant)>,
    /// Whether this connection asked for the thumbnail feed (Protocol
    /// 2.59). Records still in flight after it is turned off are dropped.
    input_thumbnails_subscribed: bool,
    /// The `paged_page_request`s still unanswered, by request id (IN-014).
    paged_requests: BTreeMap<String, fm_protocol::PagedPageKey>,
    /// The decoded page answers (notes and thumbnails), at most
    /// [`MAX_RETAINED_PAGED_PAGES`].
    paged_pages: BTreeMap<fm_protocol::PagedPageKey, fm_protocol::PagedPageAnswer>,
}

/// Most input thumbnails a session keeps; the oldest-received one makes room
/// for a new input's.
pub const MAX_RETAINED_INPUT_THUMBNAILS: usize = 256;
/// Most paged input page answers a session keeps, and most requests it
/// waits on; the lowest-keyed one makes room.
pub const MAX_RETAINED_PAGED_PAGES: usize = 256;
/// Most media list item thumbnails one session keeps.
pub const MAX_RETAINED_ITEM_THUMBNAILS: usize = 1_024;

#[derive(Debug)]
enum Transport {
    Tcp(TcpConnection),
    #[cfg(feature = "std-websocket")]
    WebSocket(WebSocketConnection),
}

impl Transport {
    fn send_cancellable(
        &mut self,
        message: &WireMessage,
        wait: &mut PollCancellation<'_>,
    ) -> Result<bool, TcpConnectionError> {
        match self {
            Self::Tcp(connection) => connection.send_cancellable(message, wait),
            #[cfg(feature = "std-websocket")]
            Self::WebSocket(connection) => connection
                .send_cancellable(message, wait.interval, wait.cancelled)
                .map_err(TcpConnectionError::WebSocket),
        }
    }
    fn flush_cancellable(
        &mut self,
        wait: &mut PollCancellation<'_>,
    ) -> Result<bool, TcpConnectionError> {
        match self {
            Self::Tcp(connection) => connection.flush_cancellable(wait),
            #[cfg(feature = "std-websocket")]
            Self::WebSocket(connection) => connection
                .flush_cancellable(wait.interval, wait.cancelled)
                .map_err(TcpConnectionError::WebSocket),
        }
    }
    fn send(&mut self, message: &WireMessage) -> Result<(), TcpConnectionError> {
        match self {
            Self::Tcp(connection) => connection.send(message),
            #[cfg(feature = "std-websocket")]
            Self::WebSocket(connection) => connection
                .send(message)
                .map_err(TcpConnectionError::WebSocket),
        }
    }
    fn flush(&mut self) -> Result<(), TcpConnectionError> {
        match self {
            Self::Tcp(connection) => connection.flush(),
            #[cfg(feature = "std-websocket")]
            Self::WebSocket(connection) => {
                connection.flush().map_err(TcpConnectionError::WebSocket)
            }
        }
    }
    fn receive(&mut self) -> Result<Option<WireMessage>, TcpConnectionError> {
        match self {
            Self::Tcp(connection) => connection.receive(),
            #[cfg(feature = "std-websocket")]
            Self::WebSocket(connection) => connection.receive().map_err(|error| match error {
                WebSocketReceiveError::Codec(error) => TcpConnectionError::Codec(error),
                WebSocketReceiveError::Protocol => {
                    TcpConnectionError::WebSocket("WebSocket message type or framing is invalid")
                }
                WebSocketReceiveError::Transport => {
                    TcpConnectionError::WebSocket("WebSocket read failed")
                }
            }),
        }
    }
    fn receive_timeout(&mut self, timeout: Duration) -> Result<ReceiveStatus, TcpConnectionError> {
        match self {
            Self::Tcp(connection) => connection.receive_timeout(timeout),
            #[cfg(feature = "std-websocket")]
            Self::WebSocket(connection) => connection
                .receive_timeout(timeout)
                .map_err(|error| match error {
                    WebSocketReceiveError::Codec(error) => TcpConnectionError::Codec(error),
                    WebSocketReceiveError::Protocol => TcpConnectionError::WebSocket(
                        "WebSocket message type or framing is invalid",
                    ),
                    WebSocketReceiveError::Transport => {
                        TcpConnectionError::WebSocket("WebSocket read failed")
                    }
                })
                .map(|status| ReceiveStatus {
                    message: status.message,
                    timed_out: status.timed_out,
                }),
        }
    }
    fn shutdown(&mut self) {
        match self {
            Self::Tcp(connection) => connection.shutdown(),
            #[cfg(feature = "std-websocket")]
            Self::WebSocket(connection) => connection.shutdown(),
        }
    }
}

impl TcpSession {
    #[must_use]
    pub const fn new(client: Client) -> Self {
        Self {
            client,
            connection: None,
            sent_commands: VecDeque::new(),
            pending_diagnostics: None,
            pending_clock_requests: VecDeque::new(),
            pending_frozen_stills: VecDeque::new(),
            pending_alias_effects: VecDeque::new(),
            pending_title_previews: VecDeque::new(),
            pending_title_row_cursors: VecDeque::new(),
            pending_scoreboards: VecDeque::new(),
            pending_crawls: VecDeque::new(),
            pending_multiviews: VecDeque::new(),
            pending_project_recovery: VecDeque::new(),
            pending_project_bundles: VecDeque::new(),
            pending_project_switches: VecDeque::new(),
            last_audio_meter_sequence: None,
            latest_audio_meters: None,
            last_stream_status_sequence: None,
            latest_stream_status: None,
            last_recorder_status_sequence: None,
            latest_recorder_status: None,
            latest_replay_status: None,
            latest_reel_status: None,
            latest_audio_plugin_status: None,
            latest_title_phases: None,
            last_source_sync_sequence: None,
            latest_source_sync_status: None,
            last_health_sequence: None,
            latest_health_status: None,
            last_scope_report_sequence: None,
            latest_scope_report: None,
            latest_project_recovery: None,
            monitor_sequences: [None, None],
            monitor_assemblers: [MonitorFrameAssembler::new(), MonitorFrameAssembler::new()],
            latest_monitor: [None, None],
            title_preview_assembler: TitlePreviewAssembler::new(),
            latest_title_preview: None,
            scene_preview_assembler: TitlePreviewAssembler::new(),
            latest_scene_preview: None,
            replay_preview_assembler: TitlePreviewAssembler::new(),
            latest_replay_preview: None,
            multiview_assembler: MultiviewFrameAssembler::new(),
            latest_multiview_frames: [None, None],
            latest_input_thumbnails: BTreeMap::new(),
            latest_item_thumbnails: BTreeMap::new(),
            input_thumbnails_subscribed: false,
            paged_requests: BTreeMap::new(),
            paged_pages: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn client(&self) -> &Client {
        &self.client
    }

    #[must_use]
    pub const fn client_mut(&mut self) -> &mut Client {
        &mut self.client
    }

    #[must_use]
    pub const fn connection(&self) -> Option<&TcpConnection> {
        match self.connection.as_ref() {
            Some(Transport::Tcp(connection)) => Some(connection),
            _ => None,
        }
    }

    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connection.is_some()
    }

    #[must_use]
    pub fn in_flight_len(&self) -> usize {
        self.sent_commands.len()
    }

    #[must_use]
    pub const fn latest_audio_meters(&self) -> Option<&AudioMetersMessage> {
        self.latest_audio_meters.as_ref()
    }

    #[must_use]
    pub const fn latest_stream_status(&self) -> Option<&StreamStatusMessage> {
        self.latest_stream_status.as_ref()
    }

    /// The latest realized recorder status (Protocol 2.66).
    #[must_use]
    pub const fn latest_recorder_status(&self) -> Option<&RecorderStatusMessage> {
        self.latest_recorder_status.as_ref()
    }

    /// The latest replay status (OR-012).
    #[must_use]
    pub fn latest_replay_status(&self) -> Option<&fm_protocol::ReplayStatusMessage> {
        self.latest_replay_status.as_deref()
    }

    /// The latest highlight reel status (OR-013).
    #[must_use]
    pub fn latest_reel_status(&self) -> Option<&fm_protocol::ReelStatusMessage> {
        self.latest_reel_status.as_deref()
    }

    /// The latest audio plugin status (2.129, AU-006).
    #[must_use]
    pub fn latest_audio_plugin_status(&self) -> Option<&fm_protocol::AudioPluginStatusMessage> {
        self.latest_audio_plugin_status.as_deref()
    }

    /// Asks for the replay status (OR-012); the answer arrives as
    /// [`SessionEvent::ReplayStatus`] echoing `request_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_replay_status_request(
        &mut self,
        request: fm_protocol::ReplayStatusRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::ReplayStatusRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Asks for the highlight reel status (OR-013); the answer arrives as
    /// [`SessionEvent::ReelStatus`] echoing `request_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_reel_status_request(
        &mut self,
        request: fm_protocol::ReelStatusRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::ReelStatusRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Acknowledges, silences, or unsilences one health alert rule
    /// (Protocol 2.109, `RC-015`); the answer arrives as a
    /// [`SessionEvent::HealthStatus`] echoing `request_id`, or a
    /// [`SessionEvent::ServerError`] naming it.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_health_alert_request(
        &mut self,
        request: fm_protocol::HealthAlertRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::HealthAlertRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// The latest title animation phases (Protocol 2.90): what a title
    /// timeline's playhead follows between snapshots.
    #[must_use]
    pub const fn latest_title_phases(&self) -> Option<&fm_protocol::TitlePhasesMessage> {
        self.latest_title_phases.as_ref()
    }

    /// The latest live source drift telemetry (Protocol 2.76): one sample
    /// per running live source. Cleared on disconnect.
    #[must_use]
    pub const fn latest_source_sync_status(&self) -> Option<&SourceSyncStatusMessage> {
        self.latest_source_sync_status.as_ref()
    }

    /// The latest daemon health (Protocol 2.100): CPU and GPU utilization,
    /// firing alerts, and recent notifications. Cleared on disconnect.
    #[must_use]
    pub const fn latest_health_status(&self) -> Option<&fm_protocol::HealthStatusMessage> {
        self.latest_health_status.as_ref()
    }

    /// The latest scope monitor report telemetry (SW-010, Protocol 2.193).
    #[must_use]
    pub const fn latest_scope_report(&self) -> Option<&ScopeReportMessage> {
        self.latest_scope_report.as_ref()
    }

    /// The latest project autosave and startup-recovery status (RC-012,
    /// Protocol 2.188).
    #[must_use]
    pub const fn latest_project_recovery(
        &self,
    ) -> Option<&fm_protocol::ProjectRecoveryStatusMessage> {
        self.latest_project_recovery.as_ref()
    }

    /// The latest fully assembled and decoded monitor image for `tap` and
    /// when it completed. Cleared on disconnect.
    #[must_use]
    pub fn latest_monitor_frame(&self, tap: MonitorTap) -> Option<(&MonitorImage, Instant)> {
        self.latest_monitor[tap.index()]
            .as_ref()
            .map(|(image, received_at)| (image, *received_at))
    }

    /// The latest fully assembled and decoded exact title preview and when
    /// it completed. Cleared on disconnect.
    #[must_use]
    pub fn latest_title_preview(&self) -> Option<(&TitlePreviewImage, Instant)> {
        self.latest_title_preview
            .as_ref()
            .map(|(image, received_at)| (image, *received_at))
    }

    /// The latest fully assembled and decoded exact scene preview
    /// (Protocol 2.32) and when it completed. Cleared on disconnect.
    #[must_use]
    pub fn latest_scene_preview(&self) -> Option<(&ScenePreviewImage, Instant)> {
        self.latest_scene_preview
            .as_ref()
            .map(|(image, received_at)| (image, *received_at))
    }

    /// The latest fully assembled and decoded Replay multiview (OR-014)
    /// and when it completed. Cleared on disconnect.
    #[must_use]
    pub fn latest_replay_preview(&self) -> Option<(&ReplayPreviewImage, Instant)> {
        self.latest_replay_preview
            .as_ref()
            .map(|(image, received_at)| (image, *received_at))
    }

    /// The latest fully assembled and decoded live multiview output frame of
    /// `slot` (`1` or `2`) and when it completed (SW-011, Protocol 2.184).
    /// Cleared on disconnect.
    #[must_use]
    pub fn latest_multiview_frame(&self, slot: u8) -> Option<(&MultiviewFrameImage, Instant)> {
        let index = usize::from(slot.checked_sub(1)?);
        self.latest_multiview_frames
            .get(index)?
            .as_ref()
            .map(|(image, received_at)| (image, *received_at))
    }

    /// Sends one exact scene preview request (Protocol 2.32). The answer
    /// arrives later as [`SessionEvent::ScenePreview`] parts, or as a
    /// [`SessionEvent::ServerError`] naming the same `request_id`. Previews
    /// are lossy: the server may answer only the latest of several (title
    /// and scene previews alike).
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_scene_preview(
        &mut self,
        request: ScenePreviewRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::ScenePreviewRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Sends one exact Replay multiview request (OR-014). The answer
    /// arrives later as [`SessionEvent::ReplayPreview`] parts, or as a
    /// [`SessionEvent::ServerError`] naming the same `request_id`. Previews
    /// are lossy: the server may answer only the latest of several.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_replay_preview(
        &mut self,
        request: ReplayPreviewRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::ReplayPreviewRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Sends one live multiview output frame request (SW-011, Protocol
    /// 2.184). The answer arrives later as [`SessionEvent::MultiviewFrame`]
    /// parts, or as a [`SessionEvent::ServerError`] naming the same
    /// `request_id`. Frames are lossy and latest-wins.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_multiview_frame(
        &mut self,
        request: MultiviewFrameRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::MultiviewFrameRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Asks for one audio chain's slots (2.129, AU-006). The answer arrives
    /// as [`SessionEvent::AudioPluginStatus`].
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn request_audio_plugin_status(
        &mut self,
        request: fm_protocol::AudioPluginStatusRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::AudioPluginStatusRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// The latest decoded live input thumbnail per input and when it
    /// arrived (Protocol 2.59). Empty until a subscription is on; only
    /// inputs the replicated project still has keep one.
    #[must_use]
    pub const fn latest_input_thumbnails(
        &self,
    ) -> &BTreeMap<WireInputId, (InputThumbnailImage, Instant)> {
        &self.latest_input_thumbnails
    }

    /// The latest decoded picture of each media list item (IN-006,
    /// Protocol 2.80), by list input and item id, and when it arrived.
    /// Empty until a thumbnail subscription is on; only items the
    /// replicated lists still have keep one.
    #[must_use]
    pub const fn latest_item_thumbnails(
        &self,
    ) -> &BTreeMap<(WireInputId, u32), (InputThumbnailImage, Instant)> {
        &self.latest_item_thumbnails
    }

    /// Turns this session's live input thumbnail feed on or off (Protocol
    /// 2.59). Turning it off forgets every thumbnail received and drops the
    /// ones still in flight. A fresh connection starts with the feed off, so
    /// a client that wants it subscribes again after every (re)connect.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_input_thumbnail_subscription(
        &mut self,
        enabled: bool,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.input_thumbnails_subscribed = enabled;
        if !enabled {
            self.latest_input_thumbnails.clear();
            self.latest_item_thumbnails.clear();
        }
        self.send_wire_wait(
            &WireMessage::InputThumbnailSubscription(fm_protocol::InputThumbnailSubscription {
                enabled,
            }),
            None,
        )?;
        self.flush_wire_wait(None)
    }

    /// Asks for the connected displays (Protocol 2.42). The answer arrives
    /// later as [`SessionEvent::DisplayInventory`] naming the same
    /// `request_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_display_inventory_request(
        &mut self,
        request: fm_protocol::DisplayInventoryRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::DisplayInventoryRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Asks for the daemon's capture devices (Protocol 2.47). The answer
    /// arrives later as [`SessionEvent::CaptureDevices`] naming the same
    /// `request_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_capture_devices_request(
        &mut self,
        request: fm_protocol::CaptureDevicesRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::CaptureDevicesRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Asks what the daemon can capture as screen capture inputs (IN-011).
    /// The answer arrives later as [`SessionEvent::ScreenCaptureTargets`]
    /// naming the same `request_id`; the daemon may answer only the newest
    /// of several requests.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_screen_capture_targets_request(
        &mut self,
        request: fm_protocol::ScreenCaptureTargetsRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::ScreenCaptureTargetsRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Asks the daemon's desktop to pick a screen capture input's screen or
    /// window again (IN-011, Protocol 2.85). Nothing answers an accepted
    /// request: the input's next `screen_capture_status` events show the
    /// new capture; a refusal arrives as an error naming `request_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_screen_capture_pick_request(
        &mut self,
        request: fm_protocol::ScreenCapturePickRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::ScreenCapturePickRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Asks for the daemon's system audio capture devices (Protocol 2.68).
    /// The answer arrives later as [`SessionEvent::SystemAudioDevices`]
    /// naming the same `request_id`; the daemon may answer only the newest
    /// of several requests.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_system_audio_devices_request(
        &mut self,
        request: fm_protocol::SystemAudioDevicesRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::SystemAudioDevicesRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Asks for the daemon's headphone output devices (Protocol 2.102).
    /// The answer arrives later as [`SessionEvent::AudioOutputDevices`]
    /// naming the same `request_id`; the daemon may answer only the newest
    /// of several requests.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_audio_output_devices_request(
        &mut self,
        request: fm_protocol::AudioOutputDevicesRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::AudioOutputDevicesRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Manages the daemon's web gateway pairing and paired devices
    /// (Protocol 2.71). The answer arrives later as
    /// [`SessionEvent::WebAccess`] naming the same `request_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_web_access_request(
        &mut self,
        request: fm_protocol::WebAccessRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::WebAccessRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Asks for a window of a slideshow's listing (IN-009). The answer
    /// arrives later as [`SessionEvent::SlideshowSlides`] naming the same
    /// `request_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_slideshow_slides_request(
        &mut self,
        request: fm_protocol::SlideshowSlidesRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::SlideshowSlidesRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    /// Asks for one paged input page's presenter notes or thumbnail
    /// (IN-014). The answer arrives later as [`SessionEvent::PagedPage`]
    /// naming the same `request_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_paged_page_request(
        &mut self,
        request: fm_protocol::PagedPageRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let key = fm_protocol::PagedPageKey {
            input: request.input,
            page: request.page,
            thumbnail: request.thumbnail,
        };
        let request_id = request.request_id.clone();
        self.send_wire_wait(&WireMessage::PagedPageRequest(request), None)?;
        if self.paged_requests.len() >= MAX_RETAINED_PAGED_PAGES {
            self.paged_requests.pop_first();
        }
        self.paged_requests.insert(request_id, key);
        self.flush_wire_wait(None)
    }

    /// The decoded answers to this connection's `paged_page_request`s
    /// (IN-014), by input, page, and kind. A newer answer for the same page
    /// replaces the older; all are dropped on disconnect.
    #[must_use]
    pub const fn paged_pages(
        &self,
    ) -> &BTreeMap<fm_protocol::PagedPageKey, fm_protocol::PagedPageAnswer> {
        &self.paged_pages
    }

    /// Keeps one `paged_page` answer to a request this session sent; an
    /// answer naming another input or page than its request, or one that
    /// does not decode, is dropped.
    fn keep_paged_page(&mut self, message: &fm_protocol::PagedPageMessage) {
        let Some(key) = self.paged_requests.remove(&message.request_id) else {
            return;
        };
        if key.input != message.input || key.page != message.page {
            return;
        }
        let Ok(answer) = fm_protocol::decode_paged_page(message) else {
            return;
        };
        let matches_kind = match &answer {
            fm_protocol::PagedPageAnswer::Notes(_) => !key.thumbnail,
            fm_protocol::PagedPageAnswer::Thumbnail { .. } => key.thumbnail,
            fm_protocol::PagedPageAnswer::Unavailable => true,
        };
        if !matches_kind {
            return;
        }
        if !self.paged_pages.contains_key(&key)
            && self.paged_pages.len() >= MAX_RETAINED_PAGED_PAGES
        {
            self.paged_pages.pop_first();
        }
        self.paged_pages.insert(key, answer);
    }

    /// Sends one exact title preview request (see
    /// `fm_ui_model::title_animation::preview_request`). The answer arrives
    /// later as [`SessionEvent::TitlePreview`] parts, or as a
    /// [`SessionEvent::ServerError`] naming the same `request_id`. Previews
    /// are lossy: the server may answer only the latest of several.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected or when encoding or writing the
    /// request fails.
    pub fn send_title_preview(
        &mut self,
        request: TitlePreviewRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        self.send_wire_wait(&WireMessage::TitlePreviewRequest(request), None)?;
        self.flush_wire_wait(None)
    }

    #[must_use]
    pub fn reconnect_backoff(&self) -> Option<ReconnectBackoff> {
        match self.client.state() {
            crate::ConnectionState::Backoff(backoff) => Some(*backoff),
            _ => None,
        }
    }

    #[must_use]
    pub fn into_client(self) -> Client {
        self.client
    }

    /// Connects, sends `HandshakeRequest`, and consumes snapshot or resume
    /// records until the owned client reaches `Ready`.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid client state, connection failure, malformed
    /// protocol data, an invalid handshake, or failed synchronization.
    pub fn connect(
        &mut self,
        address: SocketAddr,
        connect_timeout: Duration,
    ) -> Result<SessionEvent, TcpSessionError> {
        self.prepare_connect()?;
        let connection =
            self.connection_result(TcpConnection::connect(address, connect_timeout))?;
        self.finish_connect(Transport::Tcp(connection), None)
    }

    /// Connects over WebSocket while polling for caller-requested cancellation.
    ///
    /// # Errors
    ///
    /// Returns an error for an already connected session, an invalid
    /// WebSocket address or bearer token, or the same errors as
    /// [`Self::connect`], and returns [`TcpSessionError::Cancelled`] when
    /// `cancelled` returns `true`.
    #[cfg(feature = "std-websocket")]
    pub fn connect_websocket_cancellable(
        &mut self,
        address: SocketAddr,
        bearer_token: &str,
        connect_timeout: Duration,
        poll_interval: Duration,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<SessionEvent, TcpSessionError> {
        validate_websocket(address, bearer_token)
            .map_err(|error| TcpSessionError::Client(ClientError::InvalidConfig(error)))?;
        self.prepare_connect()?;
        let connection = if cancelled() {
            None
        } else {
            Some(
                WebSocketConnection::connect(address, bearer_token, connect_timeout)
                    .map_err(TcpConnectionError::WebSocket),
            )
        };
        if cancelled() {
            return Err(self.cancelled());
        }
        let Some(connection) = connection else {
            return Err(self.cancelled());
        };
        let mut wait = PollCancellation {
            interval: poll_interval,
            cancelled: &mut cancelled,
        };
        let connection = self.connection_result(connection)?;
        self.finish_connect(Transport::WebSocket(connection), Some(&mut wait))
    }

    /// Connects and synchronizes while polling for caller-requested cancellation.
    /// A cancelled wait closes the transport and enters reconnect backoff. Partial
    /// framed reads remain intact between polls until completion or cancellation.
    /// TCP establishment uses one attempt with `connect_timeout`; cancellation
    /// is checked before and after that attempt, so shutdown latency during the
    /// attempt is finite but may be as long as `connect_timeout`. Once connected,
    /// all protocol reads and writes poll at `poll_interval`.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::connect`], or
    /// [`TcpSessionError::Cancelled`] when `cancelled` returns `true`.
    pub fn connect_cancellable(
        &mut self,
        address: SocketAddr,
        connect_timeout: Duration,
        poll_interval: Duration,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<SessionEvent, TcpSessionError> {
        self.prepare_connect()?;
        let connection =
            TcpConnection::connect_cancellable(address, connect_timeout, &mut cancelled);
        let Some(connection) = self.connection_result(connection)? else {
            return Err(self.cancelled());
        };
        let mut wait = PollCancellation {
            interval: poll_interval,
            cancelled: &mut cancelled,
        };
        self.finish_connect(Transport::Tcp(connection), Some(&mut wait))
    }

    fn prepare_connect(&mut self) -> Result<(), TcpSessionError> {
        if self.connection.is_some() {
            return Err(TcpSessionError::AlreadyConnected);
        }
        self.client.start_connect()?;
        Ok(())
    }

    fn connection_result<T>(
        &mut self,
        result: Result<T, TcpConnectionError>,
    ) -> Result<T, TcpSessionError> {
        match result {
            Ok(connection) => Ok(connection),
            Err(TcpConnectionError::Io(error)) => {
                Err(self.disconnected(DisconnectCause::Io(error.kind())))
            }
            Err(TcpConnectionError::Codec(error)) => Err(self.codec_error(error)),
            #[cfg(feature = "std-websocket")]
            Err(TcpConnectionError::WebSocket(_error)) => {
                Err(self.disconnected(DisconnectCause::Io(io::ErrorKind::Other)))
            }
        }
    }

    fn finish_connect(
        &mut self,
        connection: Transport,
        mut wait: Option<&mut PollCancellation<'_>>,
    ) -> Result<SessionEvent, TcpSessionError> {
        self.connection = Some(connection);

        let request = self.client.transport_connected()?;
        self.send_wire_wait(&WireMessage::HandshakeRequest(request), wait.as_deref_mut())?;
        self.flush_wire_wait(wait.as_deref_mut())?;

        let Some(first) = self.read_wire_wait(wait.as_deref_mut())? else {
            return Err(self.disconnected(DisconnectCause::Eof));
        };
        let WireMessage::HandshakeResponse(response) = first else {
            self.transition_disconnect();
            return Err(TcpSessionError::ExpectedHandshake);
        };
        let mode = match response.outcome {
            HandshakeOutcome::Snapshot { .. } | HandshakeOutcome::Rejected { .. } => {
                SyncMode::Snapshot
            }
            HandshakeOutcome::Resume { .. } => SyncMode::Resume,
        };
        if let Err(error) = self.client.intake(WireMessage::HandshakeResponse(response)) {
            return Err(self.connect_client_error(error));
        }

        while self.client.state() != &crate::ConnectionState::Ready {
            let Some(message) = self.read_wire_wait(wait.as_deref_mut())? else {
                return Err(self.disconnected(DisconnectCause::Eof));
            };
            if let Err(error) = self.client.intake(message) {
                return Err(self.connect_client_error(error));
            }
        }

        self.retry_unresolved(wait)?;
        Ok(SessionEvent::Connected { mode })
    }

    /// Queues a command in the owned transport-independent client.
    ///
    /// # Errors
    ///
    /// Returns an error when the client is not ready or its bounded queue,
    /// command ID space, or idempotency constraints reject the command.
    pub fn queue_command(
        &mut self,
        payload: CommandPayload,
        idempotency_key: impl Into<String>,
        expected_revision: Option<u64>,
        deadline_ms: Option<u64>,
    ) -> Result<fm_protocol::CommandMessage, TcpSessionError> {
        Ok(self
            .client
            .queue_command(payload, idempotency_key, expected_revision, deadline_ms)?)
    }

    /// Queues a heartbeat carrying the client's latest durable cursor.
    ///
    /// # Errors
    ///
    /// Returns an error when there is no established current-protocol session, the queue is
    /// full, or the heartbeat sequence is exhausted.
    pub fn queue_heartbeat(
        &mut self,
        sent_at_ms: u64,
    ) -> Result<fm_protocol::HeartbeatMessage, TcpSessionError> {
        Ok(self.client.queue_heartbeat(sent_at_ms)?)
    }

    /// Flushes queued commands and heartbeats in order. Commands are retained
    /// as in-flight before their first write so uncertain writes can be retried.
    ///
    /// # Errors
    ///
    /// Returns an error when disconnected or when encoding, writing, or
    /// flushing a record fails.
    pub fn flush(&mut self) -> Result<usize, TcpSessionError> {
        self.flush_with(None)
    }

    /// Flushes queued records while polling all writes for cancellation.
    /// If a frame is partially written, cancellation closes the connection so
    /// the retained command is retried as a complete frame after reconnect.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::flush`], or
    /// [`TcpSessionError::Cancelled`] when `cancelled` returns `true`.
    pub fn flush_cancellable(
        &mut self,
        poll_interval: Duration,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<usize, TcpSessionError> {
        let mut wait = PollCancellation {
            interval: poll_interval,
            cancelled: &mut cancelled,
        };
        self.flush_with(Some(&mut wait))
    }

    fn flush_with(
        &mut self,
        mut wait: Option<&mut PollCancellation<'_>>,
    ) -> Result<usize, TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }

        let mut flushed = 0;
        while self.sent_commands.len() < self.client.outbound_capacity() {
            let Some(outbound) = self.client.pop_outbound() else {
                break;
            };
            let message = match outbound {
                Outbound::Command(command) => {
                    if self
                        .client
                        .command(&command.id)
                        .is_some_and(|record| record.status.is_terminal())
                    {
                        continue;
                    }
                    if !self.sent_commands.iter().any(|id| id == &command.id) {
                        self.sent_commands.push_back(command.id.clone());
                    }
                    WireMessage::Command(command)
                }
                Outbound::Heartbeat(heartbeat) => WireMessage::Heartbeat(heartbeat),
            };
            self.send_wire_wait(&message, wait.as_deref_mut())?;
            flushed += 1;
        }
        self.flush_wire_wait(wait)?;
        Ok(flushed)
    }

    /// Blocks for the next typed post-handshake session event.
    ///
    /// # Errors
    ///
    /// Returns an error when disconnected, decoding or I/O fails, the server
    /// sends an unexpected record, or the owned client rejects a record.
    pub fn receive(&mut self) -> Result<SessionEvent, TcpSessionError> {
        let message = self.read_wire()?;
        self.handle_received(message)
    }

    /// Waits for one event, returning `None` when the receive timeout elapsed.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, on I/O or decoding failure
    /// other than the timeout itself, or when the owned client rejects a
    /// received record.
    pub fn receive_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<SessionEvent>, TcpSessionError> {
        let connection = self
            .connection
            .as_mut()
            .ok_or(TcpSessionError::NotConnected)?;
        let status = match connection.receive_timeout(timeout) {
            Ok(status) => status,
            Err(TcpConnectionError::Io(error)) => {
                if error.kind() == io::ErrorKind::TimedOut {
                    return Ok(None);
                }
                return Err(self.disconnected(DisconnectCause::Io(error.kind())));
            }
            Err(TcpConnectionError::Codec(error)) => {
                self.transition_disconnect();
                return Err(TcpSessionError::Codec(error));
            }
            #[cfg(feature = "std-websocket")]
            Err(TcpConnectionError::WebSocket(_error)) => {
                return Err(self.disconnected(DisconnectCause::Io(io::ErrorKind::Other)));
            }
        };
        if status.timed_out {
            Ok(None)
        } else {
            Ok(Some(self.handle_received(status.message)?))
        }
    }

    /// Waits for one post-handshake event while polling for cancellation.
    /// Cancellation closes the current transport and enters reconnect backoff.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::receive`], or
    /// [`TcpSessionError::Cancelled`] when `cancelled` returns `true`.
    pub fn receive_cancellable(
        &mut self,
        poll_interval: Duration,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<SessionEvent, TcpSessionError> {
        let mut wait = PollCancellation {
            interval: poll_interval,
            cancelled: &mut cancelled,
        };
        let message = self.read_wire_wait(Some(&mut wait))?;
        self.handle_received(message)
    }

    /// Sends one on-demand project recovery operation (RC-012, Protocol
    /// 2.189): report status, write an autosave generation, or checkpoint the
    /// manifest. Returns at once; the answer arrives as
    /// [`SessionEvent::ProjectRecoveryResponse`] from [`Self::receive`] or as
    /// a [`SessionEvent::ServerError`] naming the request.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is invalid or
    /// already pending, too many requests are outstanding, the protocol is not
    /// current, or encoding or writing the request fails.
    pub fn send_project_recovery_request(
        &mut self,
        request: ProjectRecoveryRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "project recovery request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_project_recovery
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if self.pending_project_recovery.len() >= 16 {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "too many pending project recovery requests",
            )));
        }
        if request.protocol != CURRENT_PROTOCOL_VERSION {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "project recovery protocol must be the current version",
            )));
        }
        self.pending_project_recovery.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::ProjectRecoveryRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_project_recovery
                .retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one remote project bundle operation (RC-012, Protocol 2.190):
    /// export, template, append, relink, or a recent-projects file action.
    /// Returns at once; the answer arrives as
    /// [`SessionEvent::ProjectBundleResponse`] from [`Self::receive`] or as a
    /// [`SessionEvent::ServerError`] naming the request.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is invalid or
    /// already pending, too many requests are outstanding, the protocol is not
    /// current, or encoding or writing the request fails.
    pub fn send_project_bundle_request(
        &mut self,
        request: ProjectBundleRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "project bundle request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_project_bundles
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if self.pending_project_bundles.len() >= 16 {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "too many pending project bundle requests",
            )));
        }
        if request.protocol != CURRENT_PROTOCOL_VERSION {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "project bundle protocol must be the current version",
            )));
        }
        self.pending_project_bundles.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::ProjectBundleRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_project_bundles
                .retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one controlled project switch request (RC-012, Protocol 2.191)
    /// without waiting. An accepted answer arrives as
    /// [`SessionEvent::ProjectSwitchAccepted`] and disconnects the transport
    /// into reconnect backoff; the next handshake expects the target identity
    /// and a fresh snapshot. A refusal arrives as
    /// [`SessionEvent::ServerError`] naming the request.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is invalid or
    /// already pending, another switch is pending, the protocol is not
    /// current, or writing fails.
    pub fn send_project_switch_request(
        &mut self,
        request: ProjectSwitchRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "project switch request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if !self.pending_project_switches.is_empty() {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if request.protocol != CURRENT_PROTOCOL_VERSION {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "project switch protocol must be the current version",
            )));
        }
        self.pending_project_switches
            .push_back((request_id.clone(), request.operation.kind()));
        let result = self
            .send_wire_wait(&WireMessage::ProjectSwitchRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_project_switches.clear();
        }
        result
    }

    /// Sends one diagnostics request without waiting; the validated answer
    /// arrives as [`SessionEvent::DiagnosticsResponse`] from
    /// [`Self::receive`]. It carries every production clock's reading
    /// (SW-013, Protocol 2.149) along with the engine diagnostics.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, another diagnostics request is
    /// already pending, the request ID is invalid, or encoding or writing
    /// the request fails.
    pub fn send_diagnostics_request(
        &mut self,
        request_id: impl Into<String>,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        if self.pending_diagnostics.is_some() {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        let request_id = request_id.into();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "diagnostics request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        self.pending_diagnostics = Some(request_id.clone());
        let result = self
            .send_wire_wait(
                &WireMessage::DiagnosticsRequest(DiagnosticsRequest {
                    protocol: CURRENT_PROTOCOL_VERSION,
                    request_id,
                }),
                None,
            )
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_diagnostics = None;
        }
        result
    }

    /// Sends one production-clock control request (SW-013, Protocol 2.150)
    /// and returns at once; the daemon's answer arrives as
    /// [`SessionEvent::ClockControlResponse`] from [`Self::receive`], or as
    /// a [`SessionEvent::ServerError`] naming the request.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is already
    /// pending or invalid, or encoding or writing the request fails.
    pub fn send_clock_control_request(
        &mut self,
        request: fm_protocol::ClockControlRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "clock control request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_clock_requests
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if request.protocol != CURRENT_PROTOCOL_VERSION {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "clock control protocol must be the current version",
            )));
        }
        self.pending_clock_requests.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::ClockControlRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_clock_requests
                .retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one alias-effect read (IN-024, Protocol 2.168) and returns at
    /// once; the answer arrives as [`SessionEvent::AliasEffectsResponse`].
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is already
    /// pending or invalid, or writing the request fails.
    pub fn send_alias_effects_request(
        &mut self,
        request: fm_protocol::AliasEffectsRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "alias effects request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_alias_effects
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if request.protocol != CURRENT_PROTOCOL_VERSION {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "alias effects protocol must be the current version",
            )));
        }
        self.pending_alias_effects.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::AliasEffectsRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_alias_effects
                .retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one title data-binding preview state read (GX-005, Protocol
    /// 2.175) and returns at once; the answer arrives as
    /// [`SessionEvent::TitlePreviewStateResponse`].
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is invalid or
    /// already pending, or writing the request fails.
    pub fn send_title_preview_state_request(
        &mut self,
        request: fm_protocol::TitlePreviewStateRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "title preview state request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_title_previews
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if self.pending_title_previews.len() >= 64 {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "too many pending title preview state requests",
            )));
        }
        self.pending_title_previews.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::TitlePreviewStateRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_title_previews
                .retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one title row-cursor operation (GX-005, Protocol 2.183) and
    /// returns at once; the answer arrives as
    /// [`SessionEvent::TitleRowCursorResponse`].
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is invalid or
    /// already pending, or writing the request fails.
    pub fn send_title_row_cursor_request(
        &mut self,
        request: fm_protocol::TitleRowCursorRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "title row cursor request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_title_row_cursors
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if self.pending_title_row_cursors.len() >= 64 {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "too many pending title row cursor requests",
            )));
        }
        self.pending_title_row_cursors.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::TitleRowCursorRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_title_row_cursors
                .retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one scoreboard state read (GX-003, Protocol 2.176) and returns
    /// at once; the answer arrives as
    /// [`SessionEvent::ScoreboardStateResponse`].
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is invalid or
    /// already pending, or writing the request fails.
    pub fn send_scoreboard_state_request(
        &mut self,
        request: fm_protocol::ScoreboardStateRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "scoreboard state request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_scoreboards
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if self.pending_scoreboards.len() >= 64 {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "too many pending scoreboard state requests",
            )));
        }
        self.pending_scoreboards.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::ScoreboardStateRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_scoreboards
                .retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one crawl state read (GX-003, Protocol 2.175) and returns at
    /// once; the answer arrives as [`SessionEvent::CrawlStateResponse`].
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is invalid or
    /// already pending, or writing the request fails.
    pub fn send_crawl_state_request(
        &mut self,
        request: fm_protocol::CrawlStateRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "crawl state request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_crawls
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if self.pending_crawls.len() >= 64 {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "too many pending crawl state requests",
            )));
        }
        self.pending_crawls.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::CrawlStateRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_crawls.retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one multiview state request (SW-011, Protocol 2.182) and returns
    /// at once; the answer arrives as [`SessionEvent::MultiviewResponse`].
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is invalid or
    /// already pending, or writing the request fails.
    pub fn send_multiview_request(
        &mut self,
        request: fm_protocol::MultiviewRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "multiview request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_multiviews
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if self.pending_multiviews.len() >= 64 {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "too many pending multiview requests",
            )));
        }
        self.pending_multiviews.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::MultiviewRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_multiviews
                .retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one frozen-still export request (SW-016, Protocol 2.164) and
    /// returns at once; the answer arrives as
    /// [`SessionEvent::FrozenStillResponse`] from [`Self::receive`], or as a
    /// [`SessionEvent::ServerError`] naming the request.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, the request ID is already
    /// pending or invalid, or encoding or writing the request fails.
    pub fn send_frozen_still_request(
        &mut self,
        request: fm_protocol::FrozenStillRequest,
    ) -> Result<(), TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        let request_id = request.request_id.clone();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "frozen still request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        if self
            .pending_frozen_stills
            .iter()
            .any(|pending| pending == &request_id)
        {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        if request.protocol != CURRENT_PROTOCOL_VERSION {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "frozen still protocol must be the current version",
            )));
        }
        self.pending_frozen_stills.push_back(request_id.clone());
        let result = self
            .send_wire_wait(&WireMessage::FrozenStillRequest(request), None)
            .and_then(|()| self.flush_wire_wait(None));
        if result.is_err() {
            self.pending_frozen_stills
                .retain(|pending| pending != &request_id);
        }
        result
    }

    /// Sends one diagnostics request and waits for its matching response.
    /// Valid durable and runtime events, command results, and heartbeat
    /// acknowledgements may arrive while waiting; they are reconciled into the
    /// client without being returned.
    ///
    /// # Errors
    ///
    /// Returns an error when not connected, another diagnostics request is
    /// already pending, the request ID is invalid, `cancelled` returns
    /// `true`, or the request, response wait, or response validation fails.
    #[allow(clippy::too_many_lines)] // one drain arm per lossy record kind
    pub fn send_diagnostics_cancellable(
        &mut self,
        request_id: impl Into<String>,
        poll_interval: Duration,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<SessionEvent, TcpSessionError> {
        if self.connection.is_none() {
            return Err(TcpSessionError::NotConnected);
        }
        if self.pending_diagnostics.is_some() {
            return Err(TcpSessionError::UnexpectedMessage);
        }
        let request_id = request_id.into();
        if request_id.is_empty()
            || request_id.len() > 128
            || !request_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(TcpSessionError::Client(ClientError::InvalidConfig(
                "diagnostics request ID must be 1-128 ASCII graphic bytes",
            )));
        }
        self.pending_diagnostics = Some(request_id.clone());
        let mut wait = PollCancellation {
            interval: poll_interval,
            cancelled: &mut cancelled,
        };
        let result = (|| {
            self.send_wire_wait(
                &WireMessage::DiagnosticsRequest(DiagnosticsRequest {
                    protocol: CURRENT_PROTOCOL_VERSION,
                    request_id: request_id.clone(),
                }),
                Some(&mut wait),
            )?;
            self.flush_wire_wait(Some(&mut wait))?;
            loop {
                let Some(message) = self.read_wire_wait(Some(&mut wait))? else {
                    return Err(self.disconnected(DisconnectCause::Eof));
                };
                self.reject_interleaved_monitor_group(&message)?;
                match message {
                    WireMessage::DiagnosticsResponse(response) => {
                        if response.protocol != CURRENT_PROTOCOL_VERSION
                            || response.request_id != request_id
                            || self.client.session().is_none_or(|session| {
                                response.engine.engine_id != session.server.engine_id
                                    || response.engine.state_epoch != session.server.state_epoch
                                    || response.engine.log_id != session.server.log_id
                            })
                        {
                            self.transition_disconnect();
                            return Err(TcpSessionError::UnexpectedMessage);
                        }
                        return Ok(SessionEvent::DiagnosticsResponse { response });
                    }
                    WireMessage::Event(event) => {
                        let intake = self.intake(WireMessage::Event(event.clone()))?;
                        if intake != Intake::EventApplied {
                            return Err(TcpSessionError::UnexpectedMessage);
                        }
                    }
                    WireMessage::RuntimeEvent(event) => {
                        let intake = self.intake(WireMessage::RuntimeEvent(event.clone()))?;
                        if intake != Intake::RuntimeEventObserved {
                            return Err(TcpSessionError::UnexpectedMessage);
                        }
                    }
                    // The server answers in order, so a command or heartbeat
                    // sent before this request is answered before it. Both are
                    // reconciled exactly as `receive` would reconcile them.
                    WireMessage::CommandResult(result) => {
                        self.intake(WireMessage::CommandResult(result.clone()))?;
                        let id = result_id(&result);
                        self.sent_commands.retain(|sent| sent != id);
                    }
                    WireMessage::HeartbeatAcknowledgement(acknowledgement) => {
                        if let Err(error) = self
                            .client
                            .intake(WireMessage::HeartbeatAcknowledgement(acknowledgement))
                        {
                            self.transition_disconnect();
                            return Err(TcpSessionError::Client(error));
                        }
                    }
                    WireMessage::AudioMeters(meters) => {
                        self.validate_audio_meters(&meters)?;
                    }
                    WireMessage::ClockControlResponse(response) => {
                        if response.protocol != CURRENT_PROTOCOL_VERSION
                            || !self
                                .pending_clock_requests
                                .iter()
                                .any(|pending| pending == &response.request_id)
                        {
                            self.transition_disconnect();
                            return Err(TcpSessionError::UnexpectedMessage);
                        }
                        self.pending_clock_requests
                            .retain(|pending| pending != &response.request_id);
                    }
                    // A still answer can race a diagnostics wait; it is
                    // validated and consumed so it never disconnects.
                    WireMessage::FrozenStillResponse(response) => {
                        if response.protocol != CURRENT_PROTOCOL_VERSION
                            || !self
                                .pending_frozen_stills
                                .iter()
                                .any(|pending| pending == &response.request_id)
                        {
                            self.transition_disconnect();
                            return Err(TcpSessionError::UnexpectedMessage);
                        }
                        self.pending_frozen_stills
                            .retain(|pending| pending != &response.request_id);
                    }
                    WireMessage::AliasEffectsResponse(response) => {
                        if response.protocol != CURRENT_PROTOCOL_VERSION
                            || !self
                                .pending_alias_effects
                                .iter()
                                .any(|pending| pending == &response.request_id)
                        {
                            self.transition_disconnect();
                            return Err(TcpSessionError::UnexpectedMessage);
                        }
                        self.pending_alias_effects
                            .retain(|pending| pending != &response.request_id);
                    }
                    WireMessage::StreamStatus(status) => {
                        self.validate_stream_status(&status)?;
                    }
                    WireMessage::RecorderStatus(status) => {
                        self.validate_recorder_status(&status)?;
                    }
                    WireMessage::ReplayStatus(status) => {
                        self.latest_replay_status = Some(status);
                    }
                    WireMessage::AudioPluginStatus(status) => {
                        self.latest_audio_plugin_status = Some(status);
                    }
                    WireMessage::ReelStatus(status) => {
                        self.latest_reel_status = Some(status);
                    }
                    WireMessage::TitlePhases(phases) => {
                        self.latest_title_phases = Some(phases);
                    }
                    WireMessage::SourceSyncStatus(status) => {
                        self.validate_source_sync_status(&status)?;
                    }
                    WireMessage::HealthStatus(status) => {
                        self.validate_health_status(&status)?;
                    }
                    WireMessage::ScopeReport(report) => {
                        self.validate_scope_report(&report)?;
                    }
                    WireMessage::ProjectRecoveryStatus(status) => {
                        self.validate_project_recovery_status(&status)?;
                    }
                    WireMessage::MonitorFrame(frame) => {
                        self.validate_monitor_frame(&frame)?;
                    }
                    WireMessage::InputThumbnail(thumbnail) => {
                        self.validate_input_thumbnail(&thumbnail)?;
                    }
                    WireMessage::TitlePreviewFrame(frame) => {
                        self.validate_title_preview(&frame)?;
                    }
                    WireMessage::ScenePreviewFrame(frame) => {
                        self.validate_scene_preview(&frame)?;
                    }
                    WireMessage::ReplayPreviewFrame(frame) => {
                        self.validate_replay_preview(&frame)?;
                    }
                    WireMessage::MultiviewFrame(frame) => {
                        self.validate_multiview_frame(&frame)?;
                    }
                    // A page answer is lossy; the panel asks again.
                    WireMessage::PagedPage(_) => {}
                    _ => {
                        self.transition_disconnect();
                        return Err(TcpSessionError::UnexpectedMessage);
                    }
                }
            }
        })();
        self.pending_diagnostics = None;
        result
    }

    /// A durable gap the client cannot bridge disconnects so the next
    /// connection takes a fresh snapshot.
    fn durable_gap(
        &mut self,
        gap: fm_protocol::DurableGap,
    ) -> Result<SessionEvent, TcpSessionError> {
        let result = self.client.intake(WireMessage::DurableGap(gap.clone()));
        if let Err(error) = result {
            if matches!(error, ClientError::ResyncRequired { .. }) {
                self.transition_disconnect();
                return Ok(SessionEvent::DurableGap { gap });
            }
            return Err(self.client_error(error));
        }
        Ok(SessionEvent::DurableGap { gap })
    }

    #[allow(clippy::too_many_lines)] // one dispatch arm per wire record
    fn handle_received(
        &mut self,
        message: Option<WireMessage>,
    ) -> Result<SessionEvent, TcpSessionError> {
        let Some(message) = message else {
            let backoff = self.transition_disconnect();
            return Ok(SessionEvent::Disconnected {
                cause: DisconnectCause::Eof,
                backoff,
            });
        };
        self.reject_interleaved_monitor_group(&message)?;

        match message {
            WireMessage::Event(event) => {
                let intake = self.intake(WireMessage::Event(event.clone()))?;
                // A removed input's thumbnail goes with it.
                self.retain_known_input_thumbnails();
                Ok(SessionEvent::Event { event, intake })
            }
            WireMessage::RuntimeEvent(event) => {
                let intake = self.intake(WireMessage::RuntimeEvent(event.clone()))?;
                Ok(SessionEvent::RuntimeEvent { event, intake })
            }
            WireMessage::CommandResult(result) => {
                let intake = self.intake(WireMessage::CommandResult(result.clone()))?;
                let id = result_id(&result);
                self.sent_commands.retain(|sent| sent != id);
                Ok(SessionEvent::CommandResult { result, intake })
            }
            WireMessage::HeartbeatAcknowledgement(acknowledgement) => {
                if let Err(error) = self.client.intake(WireMessage::HeartbeatAcknowledgement(
                    acknowledgement.clone(),
                )) {
                    self.transition_disconnect();
                    return Err(TcpSessionError::Client(error));
                }
                Ok(SessionEvent::HeartbeatAcknowledged { acknowledgement })
            }
            WireMessage::AudioMeters(meters) => {
                self.validate_audio_meters(&meters)?;
                Ok(SessionEvent::AudioMeters { meters })
            }
            WireMessage::TitlePhases(phases) => {
                self.latest_title_phases = Some(phases.clone());
                Ok(SessionEvent::TitlePhases { phases })
            }
            WireMessage::StreamStatus(status) => {
                self.validate_stream_status(&status)?;
                Ok(SessionEvent::StreamStatus { status })
            }
            WireMessage::RecorderStatus(status) => {
                self.validate_recorder_status(&status)?;
                Ok(SessionEvent::RecorderStatus { status })
            }
            WireMessage::ReplayStatus(status) => {
                self.latest_replay_status = Some(status.clone());
                Ok(SessionEvent::ReplayStatus { status })
            }
            WireMessage::AudioPluginStatus(status) => {
                self.latest_audio_plugin_status = Some(status.clone());
                Ok(SessionEvent::AudioPluginStatus { status })
            }
            WireMessage::ReelStatus(status) => {
                self.latest_reel_status = Some(status.clone());
                Ok(SessionEvent::ReelStatus(status))
            }
            WireMessage::SourceSyncStatus(status) => {
                self.validate_source_sync_status(&status)?;
                Ok(SessionEvent::SourceSyncStatus { status })
            }
            WireMessage::HealthStatus(status) => {
                self.validate_health_status(&status)?;
                Ok(SessionEvent::HealthStatus { status })
            }
            WireMessage::ScopeReport(report) => {
                self.validate_scope_report(&report)?;
                Ok(SessionEvent::ScopeReport {
                    report: report.clone(),
                })
            }
            WireMessage::ProjectRecoveryStatus(status) => {
                self.validate_project_recovery_status(&status)?;
                Ok(SessionEvent::ProjectRecoveryStatus { status })
            }
            WireMessage::ProjectRecoveryResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_project_recovery
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.validate_project_recovery_status(&response.status)?;
                self.pending_project_recovery
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::ProjectRecoveryResponse { response })
            }
            WireMessage::ProjectBundleResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_project_bundles
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_project_bundles
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::ProjectBundleResponse { response })
            }
            WireMessage::ProjectSwitchResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self.pending_project_switches.iter().any(|(pending, kind)| {
                        pending == &response.request_id && *kind == response.kind
                    })
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_project_switches.clear();
                if let Err(error) = self
                    .client
                    .prepare_project_switch(&response.target_identity)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::Client(error));
                }
                let backoff = self.transition_disconnect();
                Ok(SessionEvent::ProjectSwitchAccepted {
                    response,
                    backoff: Box::new(backoff),
                })
            }
            WireMessage::DiagnosticsResponse(response) => {
                let expected = self.pending_diagnostics.take();
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || expected.as_deref() != Some(response.request_id.as_str())
                    || self.client.session().is_none_or(|session| {
                        response.engine.engine_id != session.server.engine_id
                            || response.engine.state_epoch != session.server.state_epoch
                            || response.engine.log_id != session.server.log_id
                    })
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                Ok(SessionEvent::DiagnosticsResponse { response })
            }
            WireMessage::ClockControlResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_clock_requests
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_clock_requests
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::ClockControlResponse { response })
            }
            WireMessage::FrozenStillResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_frozen_stills
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_frozen_stills
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::FrozenStillResponse { response })
            }
            WireMessage::AliasEffectsResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_alias_effects
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_alias_effects
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::AliasEffectsResponse { response })
            }
            WireMessage::TitlePreviewStateResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_title_previews
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_title_previews
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::TitlePreviewStateResponse { response })
            }
            WireMessage::TitleRowCursorResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_title_row_cursors
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_title_row_cursors
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::TitleRowCursorResponse { response })
            }
            WireMessage::ScoreboardStateResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_scoreboards
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_scoreboards
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::ScoreboardStateResponse { response })
            }
            WireMessage::CrawlStateResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_crawls
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_crawls
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::CrawlStateResponse { response })
            }
            WireMessage::MultiviewResponse(response) => {
                if response.protocol != CURRENT_PROTOCOL_VERSION
                    || !self
                        .pending_multiviews
                        .iter()
                        .any(|pending| pending == &response.request_id)
                {
                    self.transition_disconnect();
                    return Err(TcpSessionError::UnexpectedMessage);
                }
                self.pending_multiviews
                    .retain(|pending| pending != &response.request_id);
                Ok(SessionEvent::MultiviewResponse { response })
            }
            WireMessage::MonitorFrame(frame) => {
                let complete = self.validate_monitor_frame(&frame)?;
                Ok(SessionEvent::MonitorFrame {
                    tap: frame.tap,
                    complete,
                })
            }
            WireMessage::InputThumbnail(thumbnail) => {
                self.validate_input_thumbnail(&thumbnail)?;
                Ok(SessionEvent::InputThumbnail {
                    input: thumbnail.input,
                })
            }
            WireMessage::TitlePreviewFrame(frame) => self.preview_part(frame, PreviewKind::Title),
            WireMessage::ReplayPreviewFrame(frame) => self.preview_part(frame, PreviewKind::Replay),
            WireMessage::MultiviewFrame(frame) => {
                let request_id = frame.request_id.clone();
                let slot = frame.slot;
                let complete = self.validate_multiview_frame(&frame)?;
                Ok(SessionEvent::MultiviewFrame {
                    request_id,
                    slot,
                    complete,
                })
            }
            WireMessage::PagedPage(message) => {
                self.keep_paged_page(&message);
                Ok(SessionEvent::PagedPage { message })
            }
            WireMessage::ScenePreviewFrame(frame) => self.preview_part(frame, PreviewKind::Scene),
            WireMessage::DurableGap(gap) => self.durable_gap(gap),
            WireMessage::Error(error)
                if error.error.code == "server_shutting_down" && error.error.retryable =>
            {
                let backoff = self.transition_disconnect();
                Ok(SessionEvent::Disconnected {
                    cause: DisconnectCause::ServerShutdown,
                    backoff,
                })
            }
            WireMessage::Error(error) => {
                if let Some(request_id) = &error.request_id {
                    self.pending_project_recovery
                        .retain(|pending| pending != request_id);
                    self.pending_project_bundles
                        .retain(|pending| pending != request_id);
                    self.pending_project_switches
                        .retain(|(pending, _)| pending != request_id);
                }
                Ok(SessionEvent::ServerError(error))
            }
            WireMessage::DisplayInventory(message) => {
                self.intake(WireMessage::DisplayInventory(message.clone()))?;
                Ok(SessionEvent::DisplayInventory { message })
            }
            WireMessage::CaptureDevices(message) => {
                self.intake(WireMessage::CaptureDevices(message.clone()))?;
                Ok(SessionEvent::CaptureDevices { message })
            }
            WireMessage::SystemAudioDevices(message) => {
                self.intake(WireMessage::SystemAudioDevices(message.clone()))?;
                Ok(SessionEvent::SystemAudioDevices { message })
            }
            WireMessage::AudioOutputDevices(message) => {
                self.intake(WireMessage::AudioOutputDevices(message.clone()))?;
                Ok(SessionEvent::AudioOutputDevices { message })
            }
            WireMessage::WebAccess(message) => {
                self.intake(WireMessage::WebAccess(message.clone()))?;
                Ok(SessionEvent::WebAccess { message })
            }
            WireMessage::SlideshowSlides(message) => {
                self.intake(WireMessage::SlideshowSlides(message.clone()))?;
                Ok(SessionEvent::SlideshowSlides { message })
            }
            WireMessage::ScreenCaptureTargets(message) => {
                self.intake(WireMessage::ScreenCaptureTargets(message.clone()))?;
                Ok(SessionEvent::ScreenCaptureTargets { message })
            }
            // Title, playlist, grade, title animation, title layout, scene
            // animation, scene layout, and animation preset states complete a
            // snapshot while
            // connecting; one arriving afterwards is out of order and forces a
            // fresh snapshot.
            message @ (WireMessage::TitleState(_)
            | WireMessage::PlaylistState(_)
            | WireMessage::GradeState(_)
            | WireMessage::TitleAnimationState(_)
            | WireMessage::TitleLayoutState(_)
            | WireMessage::SceneAnimationState(_)
            | WireMessage::SceneLayoutState(_)
            | WireMessage::AnimationPresetState(_)
            | WireMessage::MediaState(_)
            | WireMessage::CueListState(_)
            | WireMessage::ScriptState(_)
            | WireMessage::ShortcutState(_)
            | WireMessage::StillState(_)
            | WireMessage::MediaListState(_)
            | WireMessage::AudioStripDspState(_)
            | WireMessage::AudioStripSendState(_)
            | WireMessage::PagedState(_)) => {
                self.intake(message)?;
                self.transition_disconnect();
                Err(TcpSessionError::UnexpectedMessage)
            }
            WireMessage::Command(_)
            | WireMessage::ProjectRecoveryRequest(_)
            | WireMessage::ProjectBundleRequest(_)
            | WireMessage::ProjectSwitchRequest(_)
            | WireMessage::InputThumbnailSubscription(_)
            | WireMessage::TitlePreviewRequest(_)
            | WireMessage::ScenePreviewRequest(_)
            | WireMessage::ReplayPreviewRequest(_)
            | WireMessage::Snapshot(_)
            | WireMessage::HandshakeRequest(_)
            | WireMessage::HandshakeResponse(_)
            | WireMessage::DurableEventBatch(_)
            | WireMessage::Heartbeat(_)
            | WireMessage::CapabilityReport(_)
            | WireMessage::DiagnosticsRequest(_)
            | WireMessage::ClockControlRequest(_)
            | WireMessage::PtzPresetsRequest(_)
            | WireMessage::PtzPresetsResponse(_)
            | WireMessage::DisplayInventoryRequest(_)
            | WireMessage::CaptureDevicesRequest(_)
            | WireMessage::SystemAudioDevicesRequest(_)
            | WireMessage::AudioOutputDevicesRequest(_)
            | WireMessage::WebAccessRequest(_)
            | WireMessage::SlideshowSlidesRequest(_)
            | WireMessage::PagedPageRequest(_)
            | WireMessage::ScreenCaptureTargetsRequest(_)
            | WireMessage::ScreenCapturePickRequest(_)
            | WireMessage::ReplayStatusRequest(_)
            | WireMessage::AliasEffectsRequest(_)
            | WireMessage::TitleRowSourceRequest(_)
            | WireMessage::TitleRowSourceResponse(_)
            | WireMessage::TitlePreviewStateRequest(_)
            | WireMessage::TitleRowCursorRequest(_)
            | WireMessage::ScoreboardStateRequest(_)
            | WireMessage::CrawlStateRequest(_)
            | WireMessage::MultiviewRequest(_)
            | WireMessage::MultiviewFrameRequest(_)
            | WireMessage::FrozenStillRequest(_)
            | WireMessage::AudioPluginStatusRequest(_)
            | WireMessage::ReelStatusRequest(_)
            | WireMessage::HealthAlertRequest(_) => {
                self.transition_disconnect();
                Err(TcpSessionError::UnexpectedMessage)
            }
        }
    }

    /// Closes an established session and enters backoff once.
    pub fn disconnect(&mut self) -> Option<ReconnectBackoff> {
        self.connection.as_mut()?.shutdown();
        Some(self.transition_disconnect())
    }

    fn retry_unresolved(
        &mut self,
        mut wait: Option<&mut PollCancellation<'_>>,
    ) -> Result<(), TcpSessionError> {
        let ids = self.sent_commands.clone();
        for id in ids {
            let Some(record) = self.client.command(&id) else {
                self.sent_commands.retain(|sent| sent != &id);
                continue;
            };
            if record.status.is_terminal() {
                self.sent_commands.retain(|sent| sent != &id);
                continue;
            }
            let message = WireMessage::Command(record.command.clone());
            self.send_wire_wait(&message, wait.as_deref_mut())?;
        }
        self.flush_wire_wait(wait)
    }

    fn send_wire_wait(
        &mut self,
        message: &WireMessage,
        wait: Option<&mut PollCancellation<'_>>,
    ) -> Result<(), TcpSessionError> {
        let connection = self
            .connection
            .as_mut()
            .ok_or(TcpSessionError::NotConnected)?;
        let result = match wait {
            Some(wait) => connection.send_cancellable(message, wait),
            None => connection.send(message).map(|()| true),
        };
        match result {
            Ok(true) => Ok(()),
            Ok(false) => Err(self.cancelled()),
            Err(TcpConnectionError::Io(error)) => {
                Err(self.disconnected(DisconnectCause::Io(error.kind())))
            }
            Err(TcpConnectionError::Codec(error)) => Err(self.codec_error(error)),
            #[cfg(feature = "std-websocket")]
            Err(TcpConnectionError::WebSocket(_error)) => {
                Err(self.disconnected(DisconnectCause::Io(io::ErrorKind::Other)))
            }
        }
    }

    fn flush_wire_wait(
        &mut self,
        wait: Option<&mut PollCancellation<'_>>,
    ) -> Result<(), TcpSessionError> {
        let connection = self
            .connection
            .as_mut()
            .ok_or(TcpSessionError::NotConnected)?;
        let result = match wait {
            Some(wait) => connection.flush_cancellable(wait),
            None => connection.flush().map(|()| true),
        };
        match result {
            Ok(true) => Ok(()),
            Ok(false) => Err(self.cancelled()),
            Err(TcpConnectionError::Io(error)) => {
                Err(self.disconnected(DisconnectCause::Io(error.kind())))
            }
            Err(TcpConnectionError::Codec(error)) => Err(self.codec_error(error)),
            #[cfg(feature = "std-websocket")]
            Err(TcpConnectionError::WebSocket(_error)) => {
                Err(self.disconnected(DisconnectCause::Io(io::ErrorKind::Other)))
            }
        }
    }

    fn read_wire(&mut self) -> Result<Option<WireMessage>, TcpSessionError> {
        self.read_wire_wait(None)
    }

    fn read_wire_wait(
        &mut self,
        mut wait: Option<&mut PollCancellation<'_>>,
    ) -> Result<Option<WireMessage>, TcpSessionError> {
        loop {
            if let Some(wait) = wait.as_deref_mut()
                && (wait.cancelled)()
            {
                return Err(self.cancelled());
            }
            let connection = self
                .connection
                .as_mut()
                .ok_or(TcpSessionError::NotConnected)?;
            let result = if let Some(wait) = wait.as_deref_mut() {
                connection.receive_timeout(wait.interval)
            } else {
                let result = connection.receive();
                return match result {
                    Ok(message) => Ok(message),
                    Err(TcpConnectionError::Io(error)) => {
                        if error.kind() == io::ErrorKind::TimedOut {
                            return Ok(None);
                        }
                        Err(self.disconnected(DisconnectCause::Io(error.kind())))
                    }
                    Err(TcpConnectionError::Codec(error)) => {
                        self.transition_disconnect();
                        Err(TcpSessionError::Codec(error))
                    }
                    #[cfg(feature = "std-websocket")]
                    Err(TcpConnectionError::WebSocket(_error)) => {
                        Err(self.disconnected(DisconnectCause::Io(io::ErrorKind::Other)))
                    }
                };
            };
            match result {
                Ok(ReceiveStatus {
                    message,
                    timed_out: false,
                }) => return Ok(message),
                Ok(ReceiveStatus {
                    timed_out: true, ..
                }) => {}
                Err(TcpConnectionError::Io(error)) => {
                    if error.kind() == io::ErrorKind::TimedOut {
                        continue;
                    }
                    return Err(self.disconnected(DisconnectCause::Io(error.kind())));
                }
                Err(TcpConnectionError::Codec(error)) => {
                    self.transition_disconnect();
                    return Err(TcpSessionError::Codec(error));
                }
                #[cfg(feature = "std-websocket")]
                Err(TcpConnectionError::WebSocket(_error)) => {
                    return Err(self.disconnected(DisconnectCause::Io(io::ErrorKind::Other)));
                }
            }
        }
    }

    fn intake(&mut self, message: WireMessage) -> Result<Intake, TcpSessionError> {
        match self.client.intake(message) {
            Ok(intake) => Ok(intake),
            Err(error) => Err(self.client_error(error)),
        }
    }

    fn client_error(&mut self, error: ClientError) -> TcpSessionError {
        if matches!(
            &error,
            ClientError::RuntimeSequenceGap { .. } | ClientError::RuntimeGenerationRegressed { .. }
        ) || matches!(
            self.client.state(),
            crate::ConnectionState::ResyncRequired { .. }
        ) {
            self.transition_disconnect();
            TcpSessionError::ResyncRequired(Box::new(error))
        } else {
            TcpSessionError::Client(error)
        }
    }

    fn connect_client_error(&mut self, error: ClientError) -> TcpSessionError {
        if matches!(
            self.client.state(),
            crate::ConnectionState::ProtocolMismatch { .. }
        ) {
            if let Some(mut connection) = self.connection.take() {
                connection.shutdown();
            }
            return TcpSessionError::Client(error);
        }
        let resync = matches!(
            self.client.state(),
            crate::ConnectionState::ResyncRequired { .. }
        );
        self.transition_disconnect();
        if resync {
            TcpSessionError::ResyncRequired(Box::new(error))
        } else {
            TcpSessionError::Client(error)
        }
    }

    fn codec_error(&mut self, error: CodecError) -> TcpSessionError {
        if let Some(connection) = self.connection.as_mut() {
            connection.shutdown();
        }
        self.transition_disconnect();
        TcpSessionError::Codec(error)
    }

    fn cancelled(&mut self) -> TcpSessionError {
        let backoff = self.transition_disconnect();
        TcpSessionError::Cancelled { backoff }
    }

    fn disconnected(&mut self, cause: DisconnectCause) -> TcpSessionError {
        let backoff = self.transition_disconnect();
        TcpSessionError::Disconnected { cause, backoff }
    }

    fn transition_disconnect(&mut self) -> ReconnectBackoff {
        self.pending_diagnostics = None;
        self.pending_clock_requests.clear();
        self.pending_title_previews.clear();
        self.pending_scoreboards.clear();
        self.pending_crawls.clear();
        self.pending_multiviews.clear();
        self.pending_project_recovery.clear();
        self.pending_project_bundles.clear();
        self.pending_project_switches.clear();
        self.last_audio_meter_sequence = None;
        self.latest_audio_meters = None;
        self.last_stream_status_sequence = None;
        self.latest_stream_status = None;
        self.last_recorder_status_sequence = None;
        self.latest_recorder_status = None;
        self.latest_title_phases = None;
        self.last_source_sync_sequence = None;
        self.latest_source_sync_status = None;
        self.last_health_sequence = None;
        self.latest_health_status = None;
        self.last_scope_report_sequence = None;
        self.latest_scope_report = None;
        self.latest_project_recovery = None;
        self.monitor_sequences = [None, None];
        for assembler in &mut self.monitor_assemblers {
            assembler.reset();
        }
        self.latest_monitor = [None, None];
        self.title_preview_assembler.reset();
        self.latest_title_preview = None;
        self.scene_preview_assembler.reset();
        self.latest_scene_preview = None;
        self.replay_preview_assembler.reset();
        self.latest_replay_preview = None;
        self.multiview_assembler.reset();
        self.latest_multiview_frames = [None, None];
        self.latest_input_thumbnails.clear();
        self.latest_item_thumbnails.clear();
        self.input_thumbnails_subscribed = false;
        self.paged_requests.clear();
        self.paged_pages.clear();
        self.connection.take();
        self.client.transport_disconnected()
    }

    fn validate_audio_meters(
        &mut self,
        meters: &AudioMetersMessage,
    ) -> Result<(), TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == meters.server);
        let valid_sequence = self
            .last_audio_meter_sequence
            .is_none_or(|sequence| meters.sequence > sequence);
        if !valid_identity || !valid_sequence {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        self.last_audio_meter_sequence = Some(meters.sequence);
        self.latest_audio_meters = Some(meters.clone());
        Ok(())
    }

    fn validate_stream_status(
        &mut self,
        status: &StreamStatusMessage,
    ) -> Result<(), TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == status.server);
        let valid_sequence = self
            .last_stream_status_sequence
            .is_none_or(|sequence| status.sequence > sequence);
        if !valid_identity || !valid_sequence {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        self.last_stream_status_sequence = Some(status.sequence);
        self.latest_stream_status = Some(status.clone());
        Ok(())
    }

    /// Like [`Self::validate_stream_status`]: a foreign identity or a
    /// non-increasing sequence disconnects.
    fn validate_recorder_status(
        &mut self,
        status: &RecorderStatusMessage,
    ) -> Result<(), TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == status.server);
        let valid_sequence = self
            .last_recorder_status_sequence
            .is_none_or(|sequence| status.sequence > sequence);
        if !valid_identity || !valid_sequence {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        self.last_recorder_status_sequence = Some(status.sequence);
        self.latest_recorder_status = Some(status.clone());
        Ok(())
    }

    /// Like [`Self::validate_stream_status`]: a foreign identity or a
    /// non-increasing sequence disconnects. The codec already holds each
    /// sample to the wire contract.
    fn validate_source_sync_status(
        &mut self,
        status: &SourceSyncStatusMessage,
    ) -> Result<(), TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == status.server);
        let valid_sequence = self
            .last_source_sync_sequence
            .is_none_or(|sequence| status.sequence > sequence);
        if !valid_identity || !valid_sequence {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        self.last_source_sync_sequence = Some(status.sequence);
        self.latest_source_sync_status = Some(status.clone());
        Ok(())
    }

    /// Like [`Self::validate_source_sync_status`]: a foreign identity or a
    /// non-increasing sequence disconnects; the codec already holds the
    /// health fields to the wire contract.
    fn validate_health_status(
        &mut self,
        status: &fm_protocol::HealthStatusMessage,
    ) -> Result<(), TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == status.server);
        let valid_sequence = self
            .last_health_sequence
            .is_none_or(|sequence| status.sequence > sequence);
        if !valid_identity || !valid_sequence {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        self.last_health_sequence = Some(status.sequence);
        self.latest_health_status = Some(status.clone());
        Ok(())
    }

    /// The project-recovery status must carry this session's server identity.
    fn validate_scope_report(
        &mut self,
        report: &ScopeReportMessage,
    ) -> Result<(), TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == report.server);
        let valid_sequence = self
            .last_scope_report_sequence
            .is_none_or(|sequence| report.sequence > sequence);
        if !valid_identity || !valid_sequence || report.validate().is_err() {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        self.last_scope_report_sequence = Some(report.sequence);
        self.latest_scope_report = Some(report.clone());
        Ok(())
    }

    fn validate_project_recovery_status(
        &mut self,
        status: &fm_protocol::ProjectRecoveryStatusMessage,
    ) -> Result<(), TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == status.server);
        if !valid_identity {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        self.latest_project_recovery = Some(status.clone());
        Ok(())
    }
}

impl TcpSession {
    /// A started `monitor_frame`, `title_preview_frame`, or
    /// `scene_preview_frame` group is atomic on the wire: any other record
    /// before its last part is a protocol violation.
    fn reject_interleaved_monitor_group(
        &mut self,
        message: &WireMessage,
    ) -> Result<(), TcpSessionError> {
        let monitor_open = self
            .monitor_assemblers
            .iter()
            .any(MonitorFrameAssembler::is_in_progress);
        let preview_open = self.title_preview_assembler.is_in_progress();
        let scene_preview_open = self.scene_preview_assembler.is_in_progress();
        let replay_preview_open = self.replay_preview_assembler.is_in_progress();
        let multiview_open = self.multiview_assembler.is_in_progress();
        if (monitor_open && !matches!(message, WireMessage::MonitorFrame(_)))
            || (preview_open && !matches!(message, WireMessage::TitlePreviewFrame(_)))
            || (scene_preview_open && !matches!(message, WireMessage::ScenePreviewFrame(_)))
            || (replay_preview_open && !matches!(message, WireMessage::ReplayPreviewFrame(_)))
            || (multiview_open && !matches!(message, WireMessage::MultiviewFrame(_)))
        {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        Ok(())
    }

    /// Validates and assembles one `monitor_frame` part, returning whether it
    /// completed its group. Any violation disconnects the session.
    fn validate_monitor_frame(
        &mut self,
        frame: &MonitorFrameMessage,
    ) -> Result<bool, TcpSessionError> {
        let index = frame.tap.index();
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == frame.server);
        let valid_sequence = match self.monitor_assemblers[index].in_progress_sequence() {
            Some(sequence) => frame.sequence == sequence,
            None => self.monitor_sequences[index].is_none_or(|sequence| frame.sequence > sequence),
        };
        let interleaved = self.monitor_assemblers[1 - index].is_in_progress();
        if !valid_identity || !valid_sequence || interleaved {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        match self.monitor_assemblers[index].push(frame) {
            Ok(None) => Ok(false),
            Ok(Some(image)) => {
                self.monitor_sequences[index] = Some(image.sequence);
                self.latest_monitor[index] = Some((image, Instant::now()));
                Ok(true)
            }
            Err(_) => {
                self.transition_disconnect();
                Err(TcpSessionError::UnexpectedMessage)
            }
        }
    }
}

impl TcpSession {
    /// Validates and decodes one `input_thumbnail`. A thumbnail from another
    /// server, one whose sequence does not increase for its input (or media
    /// list item), or one that does not decode disconnects the session. A
    /// valid one is kept only while subscribed and only for an input the
    /// replicated project has (an item's, only for an item its list has):
    /// one still in flight after unsubscribing, or for an input or item
    /// just removed, is dropped.
    fn validate_input_thumbnail(
        &mut self,
        thumbnail: &InputThumbnailMessage,
    ) -> Result<(), TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == thumbnail.server);
        let latest = match thumbnail.item {
            None => self.latest_input_thumbnails.get(&thumbnail.input),
            Some(item) => self.latest_item_thumbnails.get(&(thumbnail.input, item)),
        };
        let valid_sequence = latest.is_none_or(|(image, _)| thumbnail.sequence > image.sequence);
        let image = decode_input_thumbnail(thumbnail).ok();
        let (true, true, Some(image)) = (valid_identity, valid_sequence, image) else {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        };
        self.retain_known_input_thumbnails();
        if !self.input_thumbnails_subscribed || !self.knows_input(image.input) {
            return Ok(());
        }
        if let Some(item) = image.item {
            let key = (image.input, item);
            if !self.knows_item(key) {
                return Ok(());
            }
            if !self.latest_item_thumbnails.contains_key(&key)
                && self.latest_item_thumbnails.len() >= MAX_RETAINED_ITEM_THUMBNAILS
                && let Some(oldest) = self
                    .latest_item_thumbnails
                    .iter()
                    .min_by_key(|(_, (_, received))| *received)
                    .map(|(key, _)| *key)
            {
                self.latest_item_thumbnails.remove(&oldest);
            }
            self.latest_item_thumbnails
                .insert(key, (image, Instant::now()));
            return Ok(());
        }
        if !self.latest_input_thumbnails.contains_key(&image.input)
            && self.latest_input_thumbnails.len() >= MAX_RETAINED_INPUT_THUMBNAILS
            && let Some(oldest) = self
                .latest_input_thumbnails
                .iter()
                .min_by_key(|(_, (_, received))| *received)
                .map(|(input, _)| *input)
        {
            self.latest_input_thumbnails.remove(&oldest);
        }
        self.latest_input_thumbnails
            .insert(image.input, (image, Instant::now()));
        Ok(())
    }

    /// Whether the replicated project has `input` (any input while no
    /// project state is known yet).
    fn knows_input(&self, input: WireInputId) -> bool {
        self.client
            .model()
            .state()
            .is_none_or(|state| state.inputs().contains(&input.to_domain()))
    }

    /// Whether the replicated media list of `input` has `item` (any item
    /// while no project state is known yet).
    fn knows_item(&self, (input, item): (WireInputId, u32)) -> bool {
        self.client.model().state().is_none_or(|state| {
            state
                .media_list(input.to_domain())
                .is_some_and(|list| list.items.iter().any(|known| known.id == item))
        })
    }

    /// Forgets the thumbnails of inputs the replicated project no longer
    /// has, and of media list items their lists no longer have.
    fn retain_known_input_thumbnails(&mut self) {
        let Some(state) = self.client.model().state() else {
            return;
        };
        let inputs = state.inputs();
        self.latest_input_thumbnails
            .retain(|input, _| inputs.contains(&input.to_domain()));
        self.latest_item_thumbnails.retain(|(input, item), _| {
            state
                .media_list(input.to_domain())
                .is_some_and(|list| list.items.iter().any(|known| known.id == *item))
        });
    }

    /// Validates and assembles one `title_preview_frame` part, returning
    /// whether it completed its group. Any violation disconnects the
    /// session.
    fn validate_title_preview(
        &mut self,
        frame: &TitlePreviewFrameMessage,
    ) -> Result<bool, TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == frame.server);
        if !valid_identity {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        match self.title_preview_assembler.push(frame) {
            Ok(None) => Ok(false),
            Ok(Some(image)) => {
                self.latest_title_preview = Some((image, Instant::now()));
                Ok(true)
            }
            Err(_) => {
                self.transition_disconnect();
                Err(TcpSessionError::UnexpectedMessage)
            }
        }
    }
}

/// Which exact preview record a part belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PreviewKind {
    Title,
    Scene,
    Replay,
}

impl TcpSession {
    /// The event for one received exact preview part.
    fn preview_part(
        &mut self,
        frame: TitlePreviewFrameMessage,
        kind: PreviewKind,
    ) -> Result<SessionEvent, TcpSessionError> {
        Ok(match kind {
            PreviewKind::Title => SessionEvent::TitlePreview {
                complete: self.validate_title_preview(&frame)?,
                request_id: frame.request_id,
            },
            PreviewKind::Scene => SessionEvent::ScenePreview {
                complete: self.validate_scene_preview(&frame)?,
                request_id: frame.request_id,
            },
            PreviewKind::Replay => SessionEvent::ReplayPreview {
                complete: self.validate_replay_preview(&frame)?,
                request_id: frame.request_id,
            },
        })
    }

    /// Validates and assembles one `scene_preview_frame` part, returning
    /// whether it completed its group. Any violation disconnects the
    /// session.
    fn validate_scene_preview(
        &mut self,
        frame: &TitlePreviewFrameMessage,
    ) -> Result<bool, TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == frame.server);
        if !valid_identity {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        match self.scene_preview_assembler.push(frame) {
            Ok(None) => Ok(false),
            Ok(Some(image)) => {
                self.latest_scene_preview = Some((image, Instant::now()));
                Ok(true)
            }
            Err(_) => {
                self.transition_disconnect();
                Err(TcpSessionError::UnexpectedMessage)
            }
        }
    }

    /// Validates and assembles one `replay_preview_frame` part, returning
    /// whether it completed its group. Any violation disconnects the
    /// session.
    fn validate_replay_preview(
        &mut self,
        frame: &TitlePreviewFrameMessage,
    ) -> Result<bool, TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == frame.server);
        if !valid_identity {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        match self.replay_preview_assembler.push(frame) {
            Ok(None) => Ok(false),
            Ok(Some(image)) => {
                self.latest_replay_preview = Some((image, Instant::now()));
                Ok(true)
            }
            Err(_) => {
                self.transition_disconnect();
                Err(TcpSessionError::UnexpectedMessage)
            }
        }
    }

    /// Validates and assembles one `multiview_frame` part, returning whether
    /// it completed its group. Any violation disconnects the session.
    fn validate_multiview_frame(
        &mut self,
        frame: &MultiviewFrameMessage,
    ) -> Result<bool, TcpSessionError> {
        let valid_identity = self
            .client
            .session()
            .is_some_and(|session| session.server == frame.server);
        if !valid_identity {
            self.transition_disconnect();
            return Err(TcpSessionError::UnexpectedMessage);
        }
        match self.multiview_assembler.push(frame) {
            Ok(None) => Ok(false),
            Ok(Some(image)) => {
                if let Some(index) = image.slot.checked_sub(1).map(usize::from)
                    && let Some(slot) = self.latest_multiview_frames.get_mut(index)
                {
                    *slot = Some((image, Instant::now()));
                }
                Ok(true)
            }
            Err(_) => {
                self.transition_disconnect();
                Err(TcpSessionError::UnexpectedMessage)
            }
        }
    }
}

fn result_id(result: &CommandResult) -> &str {
    match result {
        CommandResult::Accepted { id, .. } | CommandResult::Rejected { id, .. } => id,
    }
}

fn nonzero_interval(interval: Duration) -> Duration {
    if interval.is_zero() {
        Duration::from_millis(1)
    } else {
        interval
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(windows))]
    use std::{io::Read, sync::mpsc};
    use std::{
        net::{TcpListener, TcpStream},
        thread,
    };

    use super::*;

    #[test]
    fn cancellable_connect_allows_latency_beyond_poll_interval() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || listener.accept().unwrap());
        let mut checks = 0;
        let started = Instant::now();

        let connection = TcpConnection::connect_cancellable_with(
            Duration::from_secs(1),
            &mut || {
                checks += 1;
                false
            },
            |timeout| {
                thread::sleep(Duration::from_millis(75));
                TcpStream::connect_timeout(&address, timeout)
            },
        )
        .unwrap();

        assert!(connection.is_some());
        assert_eq!(checks, 2, "connect was split into abandoned attempts");
        assert!(started.elapsed() >= Duration::from_millis(75));
        server.join().unwrap();
    }

    // Both large-frame tests need loopback back-pressure: a peer that does
    // not read must make a 16 or 64 MiB write block. Windows loopback TCP
    // accepts frames that large outright (the whole write returns at once,
    // so there is no blocked write to cancel and no partial write to
    // resume), so they run where the premise holds.
    #[cfg(not(windows))]
    #[test]
    fn blocked_write_observes_cancellation_within_one_poll() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (release_tx, release_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            release_rx.recv().unwrap();
        });
        let mut connection = TcpConnection::connect(address, Duration::from_secs(1)).unwrap();
        let bytes = vec![b'x'; 64 * 1024 * 1024];
        let started = Instant::now();
        let mut cancelled = || started.elapsed() >= Duration::from_millis(100);
        let mut wait = PollCancellation {
            interval: Duration::from_millis(10),
            cancelled: &mut cancelled,
        };

        assert!(!connection.write_all_cancellable(&bytes, &mut wait).unwrap());
        assert!(started.elapsed() < Duration::from_secs(1));
        connection.shutdown();
        release_tx.send(()).unwrap();
        server.join().unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn timed_writes_resume_without_repeating_partial_bytes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(100));
            let mut received = Vec::new();
            stream.read_to_end(&mut received).unwrap();
            received
        });
        let mut connection = TcpConnection::connect(address, Duration::from_secs(1)).unwrap();
        let mut bytes = vec![b'x'; 16 * 1024 * 1024];
        bytes.push(b'\n');
        let mut checks = 0;
        let mut wait = PollCancellation {
            interval: Duration::from_millis(10),
            cancelled: &mut || {
                checks += 1;
                false
            },
        };

        assert!(connection.write_all_cancellable(&bytes, &mut wait).unwrap());
        connection.shutdown();
        assert_eq!(server.join().unwrap(), bytes);
        assert!(checks > 1, "large frame completed without a partial write");
    }
}
