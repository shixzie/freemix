use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    num::{NonZeroU32, NonZeroU128},
    path::{Path, PathBuf},
    process::{Child, Command as ProcessCommand, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use fm_client::{
    Client as ProtocolClient, ClientConfig, ClientError, ConnectionState, Intake, Outbound,
};
#[cfg(unix)]
use fm_client::{DisconnectCause, SessionEvent, TcpSession};
use fm_model::{
    AudioBus, Input, InputAudioStripState, InputGainMilliDb, InputKind, Layer, LayerGeometry,
    MainMix, Output, Project, ProjectSettings, RecorderSlot, RectMask, RestartPolicy, Rgba8,
    Rotation, Scene, SimulatedAudio, SimulatedInput, SimulatedVideo, SolidColor, SourceRef,
    StartupPolicy, StreamEndpoint, StreamKey, StreamProtocol, StreamTarget, StreamTargetId,
};
use fm_persistence::{
    ManualTransitionKind as PersistedManualTransitionKind, ProjectPosition, ProjectStore,
    RuntimeRouting, StoredProject,
};
use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, ClientType, CommandMessage, CommandPayload, CommandResult,
    DiagnosticsRequest, DiagnosticsResponse, EngineIdentity, EventCursor, EventPayload,
    FrozenStillRequest, HandshakeOutcome, HandshakeRequest, HeartbeatMessage, ManualTransitionKind,
    ManualTransitionPosition, ManualTransitionStatus, ProtocolVersion, PtzPresetStatus,
    PtzPresetsRequest, PtzPresetsResponse, ResumeCursor, Role, RuntimeLifecycleEvent,
    ServerIdentity, SnapshotReason, StingerAudioPolicy, StingerMissingMediaFallback, WireInputId,
    WireMessage, WireStingerSlotId, WireStreamTargetId, decode_line, encode_line,
};
use fm_types::{
    AudioFormat, BusId, ChannelLayout, ColorMetadata, FrameRate, InputId, OutputId, PixelFormat,
    ProjectId, SampleFormat, SampleRate, ScanMode, SceneId, VideoDimensions, VideoFormat,
};
use freemixd::{ReadinessRecord, StatusReadinessRecord};

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const U64_MAX_ID: u128 = 18_446_744_073_709_551_615;
const PROJECT_ID: u128 = U64_MAX_ID + 42;
const INPUT_ID_BASE: u128 = U64_MAX_ID + 100;

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(name: &str) -> Self {
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("freemixd-{}-{sequence}-{name}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn project_path(&self) -> PathBuf {
        self.0.join("show.freemix")
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Daemon {
    child: Option<Child>,
    address: SocketAddr,
    project_id: ProjectId,
}

impl Daemon {
    fn start(project: &Path) -> Self {
        Self::start_with_once(project, true)
    }

    fn start_without_once(project: &Path) -> Self {
        Self::start_with_once(project, false)
    }

    fn start_with_diagnostic_stop_after(project: &Path, duration: &str) -> Self {
        let mut child = ProcessCommand::new(env!("CARGO_BIN_EXE_freemixd"))
            .arg("serve")
            .arg(project)
            .args(["--diagnostic-stop-after", duration])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = read_startup_lines(&mut child, 1);
        let readiness = match lines[0].parse::<ReadinessRecord>() {
            Ok(readiness) => readiness,
            Err(error) => startup_failure(&mut child, &lines, &error.to_string(), None),
        };
        Self {
            child: Some(child),
            address: readiness.address,
            project_id: readiness.project_id,
        }
    }

    #[cfg(unix)]
    fn start_web(project: &Path, token: &str) -> (Self, SocketAddr) {
        let mut child = ProcessCommand::new(env!("CARGO_BIN_EXE_freemixd"))
            .arg("serve")
            .arg(project)
            .args(["--listen", "127.0.0.1:0", "--web-listen", "127.0.0.1:0"])
            .env("FREEMIXD_WEB_TOKEN", token)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = read_startup_lines(&mut child, 2);
        let line = lines.remove(0);
        let web_line = lines.remove(0);
        let readiness = line.parse::<ReadinessRecord>().unwrap_or_else(|error| {
            startup_failure(
                &mut child,
                &[line.clone(), web_line.clone()],
                &error.to_string(),
                None,
            )
        });
        let web_address = web_line
            .strip_prefix("FREEMIXD_WEB_READY\tv=1\taddress=")
            .and_then(|line| line.strip_suffix('\n'))
            .and_then(|address| address.parse().ok())
            .unwrap_or_else(|| {
                startup_failure(&mut child, &[line, web_line], "invalid web readiness", None)
            });
        (
            Self {
                child: Some(child),
                address: readiness.address,
                project_id: readiness.project_id,
            },
            web_address,
        )
    }

    fn start_with_status(project: &Path, token: &str, once: bool) -> (Self, SocketAddr) {
        let mut command = ProcessCommand::new(env!("CARGO_BIN_EXE_freemixd"));
        command
            .arg("serve")
            .arg(project)
            .args(["--listen", "127.0.0.1:0", "--status-listen", "127.0.0.1:0"])
            .env("FREEMIXD_STATUS_TOKEN", token);
        if once {
            command.arg("--once");
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = read_startup_lines(&mut child, 2);
        let line = lines.remove(0);
        let status_line = lines.remove(0);
        let readiness = line.parse::<ReadinessRecord>().unwrap_or_else(|error| {
            startup_failure(
                &mut child,
                &[line.clone(), status_line.clone()],
                &error.to_string(),
                None,
            )
        });
        let status = status_line
            .parse::<StatusReadinessRecord>()
            .unwrap_or_else(|error| {
                startup_failure(
                    &mut child,
                    &[line.clone(), status_line.clone()],
                    &error.to_string(),
                    None,
                )
            });
        let daemon = Self {
            child: Some(child),
            address: readiness.address,
            project_id: readiness.project_id,
        };
        wait_until_ready(status.address);
        (daemon, status.address)
    }

    fn start_with_once(project: &Path, once: bool) -> Self {
        Self::start_with_env(project, once, &[])
    }

    fn start_with_env(project: &Path, once: bool, env: &[(&str, &str)]) -> Self {
        let mut command = ProcessCommand::new(env!("CARGO_BIN_EXE_freemixd"));
        command.arg("serve").arg(project);
        if once {
            command.arg("--once");
        }
        command.envs(env.iter().copied());
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = read_startup_lines(&mut child, 1);
        let readiness = match lines[0].parse::<ReadinessRecord>() {
            Ok(readiness) => readiness,
            Err(error) => startup_failure(&mut child, &lines, &error.to_string(), None),
        };
        Self {
            child: Some(child),
            address: readiness.address,
            project_id: readiness.project_id,
        }
    }

    fn connect(&self) -> Client {
        Client::connect(self.address)
    }

    fn wait_success(mut self) {
        let mut child = self.child.take().unwrap();
        let deadline = Instant::now() + EXIT_DEADLINE;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => terminate_after_wait_failure(
                    &mut child,
                    &format!("daemon did not exit within {EXIT_DEADLINE:?}"),
                ),
                Err(error) => {
                    terminate_after_wait_failure(
                        &mut child,
                        &format!("could not inspect daemon status: {error}"),
                    );
                }
            }
        };
        if !status.success() {
            let stderr = child_stderr(&mut child);
            panic!("daemon exited with {status}: {stderr}");
        }
    }

    fn stop(mut self) {
        let stopped = terminate_child(self.child.as_mut().unwrap());
        assert!(stopped, "daemon did not stop within one second");
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = terminate_child(child);
        }
    }
}

/// How long a daemon may take to exit once it is asked to stop or its last
/// client leaves. Its own shutdown is bounded at a little over a second (the
/// status listener's join dominates), but a debug build on a host with a load
/// average past its core count can take that again; this only catches a hang.
const EXIT_DEADLINE: Duration = Duration::from_secs(10);

/// How long a daemon may take to print its startup lines. Recovery replays
/// the journal first, which takes well over a second on a loaded host.
const STARTUP_DEADLINE: Duration = Duration::from_secs(15);

fn terminate_child(child: &mut Child) -> bool {
    let _ = child.kill();
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) | Err(_) => return false,
        }
    }
}

fn read_startup_lines(child: &mut Child, count: usize) -> Vec<String> {
    let stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::sync_channel::<std::io::Result<Vec<String>>>(1);
    let reader = std::thread::spawn(move || {
        let mut output = BufReader::new(stdout);
        let result = (|| {
            let mut lines = Vec::with_capacity(count);
            for _ in 0..count {
                let mut line = String::new();
                let read = output.read_line(&mut line).map_err(|error| {
                    std::io::Error::new(error.kind(), format!("{error}; stdout={lines:?}"))
                })?;
                if read == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        format!("stdout ended after {lines:?}"),
                    ));
                }
                lines.push(line);
            }
            Ok(lines)
        })();
        let _ = sender.send(result);
    });
    let deadline = Instant::now() + STARTUP_DEADLINE;
    let result = match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(result) => result,
        Err(error) => startup_failure(child, &[], &error.to_string(), Some(reader)),
    };
    let lines = match result {
        Ok(lines) => lines,
        Err(error) => startup_failure(child, &[], &error.to_string(), Some(reader)),
    };
    if reader.join().is_err() {
        startup_failure(child, &lines, "startup stdout reader panicked", None);
    }
    lines
}

fn startup_failure(
    child: &mut Child,
    stdout: &[String],
    failure: &str,
    reader: Option<std::thread::JoinHandle<()>>,
) -> ! {
    let stopped = terminate_child(child);
    if stopped && let Some(reader) = reader {
        let _ = reader.join();
    }
    let stderr = stopped.then(|| child_stderr(child));
    panic!(
        "daemon startup failed: {failure}; stdout={stdout:?}; cleanup_stopped={stopped}; stderr={stderr:?}"
    );
}

fn terminate_after_wait_failure(child: &mut Child, failure: &str) -> ! {
    let stopped = terminate_child(child);
    let stderr = stopped.then(|| child_stderr(child));
    panic!("{failure}; cleanup_stopped={stopped}; stderr={stderr:?}");
}

fn child_stderr(child: &mut Child) -> String {
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    stderr
}

struct Client {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

struct TestHandshake {
    protocol: ProtocolVersion,
    engine: EngineIdentity,
    current_revision: u64,
    resume: bool,
}

impl Client {
    fn connect(address: SocketAddr) -> Self {
        let stream = TcpStream::connect(address).unwrap();
        stream.set_nodelay(true).unwrap();
        Self {
            writer: stream.try_clone().unwrap(),
            reader: BufReader::new(stream),
        }
    }

    fn send(&mut self, message: &WireMessage) {
        let line = encode_line(message).unwrap();
        self.writer.write_all(line.as_bytes()).unwrap();
        self.writer.flush().unwrap();
    }

    fn receive(&mut self) -> WireMessage {
        let mut line = String::new();
        assert_ne!(
            self.reader.read_line(&mut line).unwrap(),
            0,
            "daemon closed TCP stream"
        );
        decode_line(&line).unwrap()
    }

    fn handshake(&mut self, cursor: Option<EventCursor>) -> TestHandshake {
        self.handshake_as(Role::Operator, cursor)
    }

    /// Receives a snapshot and, when it announces nothing sent before the
    /// scene layouts (no titles, playlist, grades, or Scene inputs), the
    /// `scene_layout_state` of every project scene (Protocol 2.35: sent
    /// whether or not a Scene input shows the scene).
    fn receive_snapshot(&mut self) -> fm_protocol::SnapshotMessage {
        let WireMessage::Snapshot(snapshot) = self.receive() else {
            panic!("expected snapshot");
        };
        if snapshot.titles.is_empty()
            && !snapshot.playlist_follows
            && snapshot.grade_states == 0
            && snapshot.scenes.is_empty()
        {
            for scene in &snapshot.layout_scenes {
                let WireMessage::SceneLayoutState(layout) = self.receive() else {
                    panic!("expected scene_layout_state after the snapshot");
                };
                assert_eq!(layout.scene, *scene);
            }
        }
        snapshot
    }

    fn handshake_as(&mut self, role: Role, cursor: Option<EventCursor>) -> TestHandshake {
        self.handshake_version_as(CURRENT_PROTOCOL_VERSION, role, cursor)
    }

    fn handshake_version(
        &mut self,
        version: ProtocolVersion,
        cursor: Option<EventCursor>,
    ) -> TestHandshake {
        self.handshake_version_as(version, Role::Operator, cursor)
    }

    fn handshake_version_as(
        &mut self,
        version: ProtocolVersion,
        role: Role,
        cursor: Option<EventCursor>,
    ) -> TestHandshake {
        let resume_cursor = cursor.map(|cursor| ResumeCursor {
            server: ServerIdentity {
                engine_id: cursor.engine.engine_id,
                project_id: PROJECT_ID.to_string(),
                state_epoch: cursor.engine.state_epoch,
                log_id: cursor.engine.log_id,
            },
            revision: cursor.revision,
        });
        self.send(&WireMessage::HandshakeRequest(HandshakeRequest {
            protocol: version,
            build: "process-test".into(),
            client_type: ClientType::Integration,
            desired_role: role,
            resume_cursor,
        }));
        let WireMessage::HandshakeResponse(response) = self.receive() else {
            panic!("expected handshake response");
        };
        let resume = matches!(response.outcome, HandshakeOutcome::Resume { .. });
        TestHandshake {
            protocol: response.protocol,
            engine: EngineIdentity {
                engine_id: response.server.engine_id,
                state_epoch: response.server.state_epoch,
                log_id: response.server.log_id,
            },
            current_revision: response.current_revision,
            resume,
        }
    }

    fn next_result(&mut self) -> CommandResult {
        loop {
            if let WireMessage::CommandResult(result) = self.receive() {
                return result;
            }
        }
    }
}

fn connect_current_client(daemon: &Daemon, client: &mut ProtocolClient) -> Client {
    let mut transport = daemon.connect();
    transport
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    transport.send(&WireMessage::HandshakeRequest(
        client.transport_connected().unwrap(),
    ));
    assert_eq!(
        client.intake(transport.receive()).unwrap(),
        Intake::Handshake
    );
    assert_eq!(
        client.intake(transport.receive()).unwrap(),
        Intake::SnapshotApplied
    );
    // Every project scene's layout follows (Protocol 2.35).
    while client.state() != &ConnectionState::Ready {
        client.intake(transport.receive()).unwrap();
    }
    transport
}

fn assert_heartbeat(client: &mut ProtocolClient, transport: &mut Client, sent_at_ms: u64) {
    let cursor = client.last_applied_cursor();
    let heartbeat = client.queue_heartbeat(sent_at_ms).unwrap();
    assert_eq!(heartbeat.last_applied, cursor);
    assert_eq!(
        client.pop_outbound(),
        Some(Outbound::Heartbeat(heartbeat.clone()))
    );
    transport.send(&WireMessage::Heartbeat(heartbeat.clone()));
    let WireMessage::HeartbeatAcknowledgement(acknowledgement) = transport.receive() else {
        panic!("expected heartbeat acknowledgement");
    };
    assert_eq!(acknowledgement.server, heartbeat.server);
    assert_eq!(acknowledgement.heartbeat_sequence, heartbeat.sequence);
    assert_eq!(
        client
            .intake(WireMessage::HeartbeatAcknowledgement(acknowledgement))
            .unwrap(),
        Intake::HeartbeatAcknowledged
    );
}

fn assert_fade_runtime_round_trip(protocol_client: &mut ProtocolClient, transport: &mut Client) {
    let command = protocol_client
        .queue_command(
            CommandPayload::Fade { duration_frames: 4 },
            "current-fade-key",
            Some(0),
            None,
        )
        .unwrap();
    assert_eq!(
        protocol_client.pop_outbound(),
        Some(Outbound::Command(command.clone()))
    );
    transport.send(&WireMessage::Command(command));

    let result = transport.receive();
    assert!(matches!(
        result,
        WireMessage::CommandResult(CommandResult::Accepted { revision: 1, .. })
    ));
    assert_eq!(
        protocol_client.intake(result).unwrap(),
        Intake::ResultReconciled
    );
    let event = transport.receive();
    let WireMessage::Event(durable_event) = &event else {
        panic!("expected durable event after command result");
    };
    let durable_revision = durable_event.cursor.revision;
    assert_eq!(durable_revision, 1);
    assert_eq!(protocol_client.intake(event).unwrap(), Intake::EventApplied);
    let durable_cursor = protocol_client.last_applied_cursor().unwrap();

    let runtime_event = transport.receive();
    let WireMessage::RuntimeEvent(runtime) = &runtime_event else {
        panic!("expected runtime event after durable event");
    };
    assert_eq!(runtime.revision, durable_revision);
    assert_eq!(runtime.generation, 1);
    assert_eq!(runtime.sequence, 1);
    assert!(matches!(
        &runtime.event,
        RuntimeLifecycleEvent::Realized { domain, .. } if domain == "switcher"
    ));
    assert_eq!(
        protocol_client.intake(runtime_event).unwrap(),
        Intake::RuntimeEventObserved
    );
    assert_eq!(protocol_client.last_applied_cursor(), Some(durable_cursor));
    let switcher = protocol_client.model().state().unwrap().switcher();
    assert_eq!(switcher.realized.program, input(2).to_domain());
    assert_eq!(switcher.realized.preview, input(1).to_domain());
    assert_eq!(switcher.runtime_generation, Some(1));
}

#[test]
fn daemon_acknowledges_only_valid_heartbeats() {
    let directory = TestDirectory::new("heartbeat-acknowledgement");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    let handshake = client.handshake(None);
    assert_eq!(handshake.protocol, CURRENT_PROTOCOL_VERSION);
    client.receive_snapshot();
    let server = ServerIdentity {
        engine_id: handshake.engine.engine_id,
        project_id: PROJECT_ID.to_string(),
        state_epoch: handshake.engine.state_epoch,
        log_id: handshake.engine.log_id,
    };
    let heartbeat = |sequence| HeartbeatMessage {
        server: server.clone(),
        sequence,
        sent_at_ms: 1_234,
        last_applied: Some(ResumeCursor {
            server: server.clone(),
            revision: handshake.current_revision,
        }),
    };

    client.send(&WireMessage::Heartbeat(heartbeat(1)));
    let WireMessage::HeartbeatAcknowledgement(acknowledgement) = client.receive() else {
        panic!("expected heartbeat acknowledgement");
    };
    assert_eq!(acknowledgement.server, server);
    assert_eq!(acknowledgement.heartbeat_sequence, 1);
    assert!(acknowledgement.received_at_ms > 0);

    let mut invalid = heartbeat(2);
    invalid.server.engine_id = "wrong-engine".to_owned();
    invalid.last_applied.as_mut().unwrap().server.engine_id = "wrong-engine".to_owned();
    client.send(&WireMessage::Heartbeat(invalid));
    let WireMessage::Error(error) = client.receive() else {
        panic!("expected invalid heartbeat error");
    };
    assert_eq!(error.error.code, "invalid_heartbeat");

    client.send(&WireMessage::Heartbeat(heartbeat(3)));
    let WireMessage::HeartbeatAcknowledgement(acknowledgement) = client.receive() else {
        panic!("invalid heartbeat produced an acknowledgement");
    };
    assert_eq!(acknowledgement.heartbeat_sequence, 3);

    drop(client);
    daemon.wait_success();
}

const STATUS_TOKEN: &str = "status-token-0123456789abcdef0123456789";

/// Sends one raw HTTP/1.1 request and returns the whole response the listener
/// wrote before closing. Write failures are tolerated so a rejected request
/// still surfaces the daemon's response instead of a client-side panic.
fn status_request(address: SocketAddr, request: &[u8]) -> String {
    try_status_request(address, request).unwrap()
}

/// The same request, tolerating a refused connection so a probe loop can keep
/// running across a daemon that is on its way out.
fn try_status_request(address: SocketAddr, request: &[u8]) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(1)).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let _ = stream.write_all(request);
    let _ = stream.flush();
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    Some(String::from_utf8_lossy(&response).into_owned())
}

/// Polls `/readyz` until the daemon reports ready.
///
/// The status listener's readiness record only says the listener is bound:
/// until the control loop's first pass beats, `/readyz` truthfully answers
/// `liveness=stalled`, so a single probe right after startup races that pass.
fn wait_until_ready(address: SocketAddr) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let readiness =
            try_status_request(address, b"GET /readyz HTTP/1.1\r\nHost: status\r\n\r\n");
        if readiness
            .as_deref()
            .is_some_and(|readiness| readiness.starts_with("HTTP/1.1 200 OK\r\n"))
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the daemon never reported ready: {readiness:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Request shapes a supervisor or a scanner actually sends: a HEAD probe, an
/// unsupported method, an absent route, a head past the cap, and a protected
/// route probed without credentials.
fn assert_status_request_shapes(status_address: SocketAddr) {
    // HEAD-default supervisors get the same headers a GET would, and no body.
    let probed = status_request(
        status_address,
        b"HEAD /healthz HTTP/1.1\r\nHost: status\r\n\r\n",
    );
    assert!(probed.starts_with("HTTP/1.1 200 OK\r\n"), "{probed}");
    assert!(probed.contains("Content-Length: "), "{probed}");
    assert!(!probed.contains("check=healthz"), "{probed}");

    let unsupported = status_request(
        status_address,
        b"POST /healthz HTTP/1.1\r\nHost: status\r\n\r\n",
    );
    assert!(
        unsupported.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"),
        "{unsupported}"
    );

    let unknown = status_request(
        status_address,
        b"GET /metrics HTTP/1.1\r\nHost: status\r\n\r\n",
    );
    assert!(
        unknown.starts_with("HTTP/1.1 404 Not Found\r\n"),
        "{unknown}"
    );

    let mut oversized = String::from("GET /healthz HTTP/1.1\r\nHost: status\r\n");
    while oversized.len() < 8 * 1024 {
        oversized.push_str("X-Padding: 0123456789012345678901234567890123456789\r\n");
    }
    oversized.push_str("\r\n");
    let rejected = status_request(status_address, oversized.as_bytes());
    assert!(
        rejected.starts_with("HTTP/1.1 413 Content Too Large\r\n"),
        "{rejected}"
    );
    assert!(
        rejected.contains("check=request\tstatus=too-large\tlimit_bytes=4096"),
        "{rejected}"
    );

    // An unauthenticated caller must not be able to confirm the protected route
    // exists by probing it with a method the route does not serve.
    let probed_route = status_request(
        status_address,
        b"POST /v1/support-bundle HTTP/1.1\r\nHost: status\r\n\r\n",
    );
    assert!(
        probed_route.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
        "{probed_route}"
    );
}

/// RFC 7235 makes the scheme case-insensitive; the token itself stays exact.
fn assert_bundle_authentication_scheme(status_address: SocketAddr) {
    let lowercase_scheme = status_request(
        status_address,
        format!(
            "GET /v1/support-bundle HTTP/1.1\r\nHost: status\r\nAuthorization: bEaReR   {STATUS_TOKEN}\r\n\r\n"
        )
        .as_bytes(),
    );
    assert!(
        lowercase_scheme.starts_with("HTTP/1.1 200 OK\r\n"),
        "{lowercase_scheme}"
    );

    let mixed_case_token = status_request(
        status_address,
        format!(
            "GET /v1/support-bundle HTTP/1.1\r\nHost: status\r\nAuthorization: Bearer {}\r\n\r\n",
            STATUS_TOKEN.to_uppercase()
        )
        .as_bytes(),
    );
    assert!(
        mixed_case_token.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
        "{mixed_case_token}"
    );
}

#[test]
fn status_listener_serves_health_readiness_and_guarded_support_bundle() {
    let directory = TestDirectory::new("status-listener");
    let project_path = directory.project_path();
    create_project(&project_path);

    let (daemon, status_address) = Daemon::start_with_status(&project_path, STATUS_TOKEN, false);

    let health = status_request(
        status_address,
        b"GET /healthz HTTP/1.1\r\nHost: status\r\n\r\n",
    );
    assert!(health.starts_with("HTTP/1.1 200 OK\r\n"), "{health}");
    assert!(
        health.contains("FREEMIXD_STATUS\tv=1\tcheck=healthz\tstatus=live\t"),
        "{health}"
    );

    let ready = status_request(
        status_address,
        b"GET /readyz HTTP/1.1\r\nHost: status\r\n\r\n",
    );
    assert!(ready.starts_with("HTTP/1.1 200 OK\r\n"), "{ready}");
    assert!(
        ready.contains(
            "check=readyz\tstatus=ready\treadiness=ready\thealth=healthy\tliveness=live\t"
        ),
        "{ready}"
    );

    assert_status_request_shapes(status_address);

    let anonymous = status_request(
        status_address,
        b"GET /v1/support-bundle HTTP/1.1\r\nHost: status\r\n\r\n",
    );
    assert!(
        anonymous.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
        "{anonymous}"
    );
    assert!(!anonymous.contains(STATUS_TOKEN), "{anonymous}");

    let wrong = status_request(
        status_address,
        b"GET /v1/support-bundle HTTP/1.1\r\nHost: status\r\nAuthorization: Bearer status-token-0123456789abcdef012345678\r\n\r\n",
    );
    assert!(
        wrong.starts_with("HTTP/1.1 401 Unauthorized\r\n"),
        "{wrong}"
    );

    let bundle = status_request(
        status_address,
        format!(
            "GET /v1/support-bundle HTTP/1.1\r\nHost: status\r\nAuthorization: Bearer {STATUS_TOKEN}\r\n\r\n"
        )
        .as_bytes(),
    );
    assert!(bundle.starts_with("HTTP/1.1 200 OK\r\n"), "{bundle}");
    assert!(
        bundle.contains("check=support-bundle\tstatus=ok\t"),
        "{bundle}"
    );
    assert!(bundle.contains("\"schema\":\"fm-support-v1\""), "{bundle}");
    assert_bundle_authentication_scheme(status_address);
    assert!(!bundle.contains(STATUS_TOKEN), "{bundle}");
    assert!(
        !bundle.contains(&project_path.display().to_string()),
        "{bundle}"
    );
    assert!(!bundle.contains(&status_address.to_string()), "{bundle}");

    daemon.stop();
}

/// Liveness and readiness are answered by the accept thread, so connections
/// that occupy the listener without ever sending a request must not be able to
/// delay or fail a supervisor probe. Sixteen of forty probes failed here before
/// the accept thread stopped handing probe sockets to the request workers.
#[test]
fn status_listener_answers_probes_while_silent_connections_flood_it() {
    const HELD: usize = 50;
    const FLOOD_THREADS: usize = 4;
    const PROBES: usize = 40;

    let directory = TestDirectory::new("status-listener-flood");
    let project_path = directory.project_path();
    create_project(&project_path);

    let (daemon, status_address) = Daemon::start_with_status(&project_path, STATUS_TOKEN, true);

    let held: Vec<TcpStream> = (0..HELD)
        .filter_map(|_| TcpStream::connect_timeout(&status_address, Duration::from_secs(1)).ok())
        .collect();
    assert_eq!(held.len(), HELD, "could not open the silent connections");

    let flooding = Arc::new(AtomicBool::new(true));
    let threads: Vec<_> = (0..FLOOD_THREADS)
        .map(|_| {
            let flooding = Arc::clone(&flooding);
            std::thread::spawn(move || {
                let mut sockets = Vec::new();
                while flooding.load(Ordering::Acquire) {
                    if let Ok(socket) =
                        TcpStream::connect_timeout(&status_address, Duration::from_secs(1))
                    {
                        sockets.push(socket);
                    }
                    if sockets.len() >= 16 {
                        sockets.clear();
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        })
        .collect();

    let mut answered = 0_usize;
    let mut slowest = Duration::ZERO;
    let mut failure = String::new();
    for _ in 0..PROBES {
        let started = Instant::now();
        let health = status_request(
            status_address,
            b"GET /healthz HTTP/1.1\r\nHost: status\r\n\r\n",
        );
        slowest = slowest.max(started.elapsed());
        if health.starts_with("HTTP/1.1 200 OK\r\n") {
            answered += 1;
        } else if failure.is_empty() {
            failure = health;
        }
    }

    flooding.store(false, Ordering::Release);
    for thread in threads {
        thread.join().unwrap();
    }
    drop(held);

    assert_eq!(
        answered, PROBES,
        "flooded listener failed a probe: {failure}"
    );
    assert!(
        slowest < Duration::from_millis(250),
        "slowest probe under flood took {slowest:?}"
    );

    let mut client = daemon.connect();
    client.handshake(None);
    drop(client);
    daemon.wait_success();
}

/// The published readiness must track the daemon, not the value startup wrote.
///
/// SIGTERM moves the daemon from ready to draining while the status listener is
/// still up, which is exactly the interval a supervisor has to be able to tell
/// apart from a crash. Probing across the signal must observe
/// `readiness=draining`, which a readiness frozen at startup never reports.
///
/// The daemon drains in a few milliseconds, which probe threads starved by a
/// loaded machine can miss: they connect during the drain but the accept
/// thread first runs after the stop. The listener answers every probe it
/// already admitted before it closes, so a probe in flight across the stop
/// reads `draining` however late the accept thread is scheduled.
#[cfg(unix)]
#[test]
fn readiness_reports_draining_after_a_cooperative_stop_request() {
    let directory = TestDirectory::new("status-listener-draining");
    let project_path = directory.project_path();
    create_project(&project_path);

    let (daemon, status_address) = Daemon::start_with_status(&project_path, STATUS_TOKEN, false);
    let ready = status_request(
        status_address,
        b"GET /readyz HTTP/1.1\r\nHost: status\r\n\r\n",
    );
    assert!(ready.contains("status=ready\treadiness=ready\t"), "{ready}");

    let probing = Arc::new(AtomicBool::new(true));
    let drained = Arc::new(AtomicBool::new(false));
    let probes: Vec<_> = (0..8)
        .map(|_| {
            let probing = Arc::clone(&probing);
            let drained = Arc::clone(&drained);
            std::thread::spawn(move || {
                while probing.load(Ordering::Acquire) && !drained.load(Ordering::Acquire) {
                    let Some(readiness) = try_status_request(
                        status_address,
                        b"GET /readyz HTTP/1.1\r\nHost: status\r\n\r\n",
                    ) else {
                        continue;
                    };
                    if readiness.contains("status=not-ready\treadiness=draining\t") {
                        assert!(
                            readiness.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
                            "{readiness}"
                        );
                        drained.store(true, Ordering::Release);
                    }
                }
            })
        })
        .collect();

    let status = ProcessCommand::new("/bin/kill")
        .args(["-TERM", &daemon.child.as_ref().unwrap().id().to_string()])
        .status()
        .unwrap();
    assert!(status.success(), "SIGTERM command failed: {status}");
    daemon.wait_success();

    probing.store(false, Ordering::Release);
    for probe in probes {
        probe.join().unwrap();
    }
    assert!(
        drained.load(Ordering::Acquire),
        "/readyz never reported the draining transition"
    );
}

#[test]
fn simulated_diagnostic_deadline_exits_cleanly() {
    let directory = TestDirectory::new("simulated-diagnostic-deadline");
    let project_path = directory.project_path();
    create_project(&project_path);

    Daemon::start_with_diagnostic_stop_after(&project_path, "50ms").wait_success();
}

#[test]
fn once_daemon_replaces_disconnected_peer_but_admits_one_live_peer() {
    let directory = TestDirectory::new("once-single-live-peer");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start(&project_path);
    drop(TcpStream::connect(daemon.address).unwrap());

    let mut first = daemon.connect();
    first
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut second = daemon.connect();
    second
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    second.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Integration,
        desired_role: Role::Operator,
        resume_cursor: None,
    }));

    first.handshake(None);
    first.receive_snapshot();
    drop(first);

    daemon.wait_success();

    let mut line = String::new();
    match second.reader.read_line(&mut line) {
        Ok(0) => {}
        Ok(_) => panic!("second live peer received a daemon response: {line}"),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::WouldBlock
            ) => {}
        Err(error) => panic!("could not inspect second live peer: {error}"),
    }
}

#[test]
fn malformed_post_handshake_record_does_not_stop_daemon() {
    let directory = TestDirectory::new("malformed-post-handshake-record");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    let mut malformed_client = daemon.connect();
    malformed_client
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    malformed_client.handshake(None);
    assert!(matches!(
        malformed_client.receive(),
        WireMessage::Snapshot(_)
    ));
    malformed_client
        .writer
        .write_all(b"malformed-record\n")
        .unwrap();
    malformed_client.writer.flush().unwrap();

    // The rest of the initial sync may already be on the wire; the daemon
    // then closes the connection.
    let mut closed = String::new();
    while malformed_client.reader.read_line(&mut closed).unwrap() != 0 {
        assert!(
            !matches!(decode_line(&closed), Ok(WireMessage::Error(_))),
            "a malformed record is dropped, not answered: {closed}"
        );
        closed.clear();
    }

    let mut next_client = daemon.connect();
    next_client
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    next_client.handshake(None);
    next_client.receive_snapshot();

    drop(next_client);
    drop(malformed_client);
    daemon.stop();
}

/// Regression: a command whose staged result the project schema refuses
/// (a blank idempotency key, which no persisted receipt may carry) stopped the
/// whole daemon. It is answered with a rejection and the same session, and
/// the daemon, keep serving commands.
#[test]
fn a_command_that_cannot_be_persisted_is_rejected_and_the_daemon_keeps_serving() {
    let directory = TestDirectory::new("unpersistable-command");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client.handshake(None);
    client.receive_snapshot();

    client.send(&command("blank-key", "   ", CommandPayload::Cut));
    assert!(matches!(
        client.next_result(),
        CommandResult::Rejected {
            id,
            code,
            current_revision: 0,
            retryable: false,
            ..
        } if id == "blank-key" && code == "invalid_command"
    ));

    client.send(&command("after", "after-key", CommandPayload::Cut));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { id, revision: 1, .. } if id == "after"
    ));
    drop(client);
    daemon.stop();
}

#[test]
fn idle_viewer_receives_operator_events_without_blocking() {
    let directory = TestDirectory::new("idle-viewer-live-events");
    let project_path = directory.project_path();
    create_project(&project_path);

    let viewer_id = "idle-viewer";
    let operator_id = "show-operator";
    assert_ne!(viewer_id, operator_id);
    let mut viewer_client = ProtocolClient::new(ClientConfig::new(
        "process-test",
        ClientType::Integration,
        Role::Viewer,
        viewer_id,
        project_id(),
    ))
    .unwrap();
    let mut operator_client = ProtocolClient::new(ClientConfig::new(
        "process-test",
        ClientType::Integration,
        Role::Operator,
        operator_id,
        project_id(),
    ))
    .unwrap();
    viewer_client.start_connect().unwrap();

    let daemon = Daemon::start_without_once(&project_path);
    let mut viewer = connect_current_client(&daemon, &mut viewer_client);
    assert_eq!(viewer_client.session().unwrap().granted_role, Role::Viewer);

    operator_client.start_connect().unwrap();
    let mut operator = connect_current_client(&daemon, &mut operator_client);
    assert_eq!(
        operator_client.session().unwrap().granted_role,
        Role::Operator
    );

    let command = operator_client
        .queue_command(CommandPayload::Cut, "two-peer-cut", Some(0), None)
        .unwrap();
    assert_eq!(command.id, "show-operator:1");
    assert_eq!(
        operator_client.pop_outbound(),
        Some(Outbound::Command(command.clone()))
    );
    operator.send(&WireMessage::Command(command.clone()));

    let result = operator.receive();
    let WireMessage::CommandResult(CommandResult::Accepted { id, revision, .. }) = &result else {
        panic!("expected accepted command result");
    };
    assert_eq!(id, &command.id);
    assert_eq!(*revision, 1);
    assert_eq!(
        operator_client.intake(result).unwrap(),
        Intake::ResultReconciled
    );

    let operator_event = operator.receive();
    let WireMessage::Event(event) = &operator_event else {
        panic!("expected durable event after command result");
    };
    assert_eq!(event.cursor.revision, 1);
    assert!(matches!(
        &event.payload,
        fm_protocol::EventPayload::DesiredSwitcher {
            program,
            preview,
            ..
        } if *program == input(2) && *preview == input(1)
    ));
    assert_eq!(
        operator_client.intake(operator_event.clone()).unwrap(),
        Intake::EventApplied
    );
    let operator_runtime = operator.receive();
    let WireMessage::RuntimeEvent(runtime) = &operator_runtime else {
        panic!("expected runtime event after durable event");
    };
    assert_eq!(runtime.revision, 1);
    assert!(matches!(
        &runtime.event,
        RuntimeLifecycleEvent::Realized { domain, .. } if domain == "switcher"
    ));
    assert_eq!(
        operator_client.intake(operator_runtime.clone()).unwrap(),
        Intake::RuntimeEventObserved
    );

    let viewer_event = viewer.receive();
    assert_eq!(viewer_event, operator_event);
    assert_eq!(
        viewer_client.intake(viewer_event).unwrap(),
        Intake::EventApplied
    );
    let viewer_runtime = viewer.receive();
    assert_eq!(viewer_runtime, operator_runtime);
    assert_eq!(
        viewer_client.intake(viewer_runtime).unwrap(),
        Intake::RuntimeEventObserved
    );

    assert_heartbeat(&mut viewer_client, &mut viewer, 1_234);
    assert_heartbeat(&mut operator_client, &mut operator, 1_235);

    drop(operator);
    drop(viewer);
    daemon.stop();
}

#[test]
fn current_client_handshake_heartbeat_and_resume_use_ordered_wire_records() {
    let directory = TestDirectory::new("current-client");
    let project_path = directory.project_path();
    create_project(&project_path);

    let mut protocol_client = ProtocolClient::new(ClientConfig::new(
        "process-test",
        ClientType::Integration,
        Role::Operator,
        "process-client",
        project_id(),
    ))
    .unwrap();
    protocol_client.start_connect().unwrap();

    let daemon = Daemon::start(&project_path);
    assert_eq!(daemon.project_id, project_id());
    let mut transport = daemon.connect();
    let request = protocol_client.transport_connected().unwrap();
    assert_eq!(request.resume_cursor, None);
    transport.send(&WireMessage::HandshakeRequest(request));

    let WireMessage::HandshakeResponse(response) = transport.receive() else {
        panic!("expected current handshake response");
    };
    assert_eq!(
        response.outcome,
        HandshakeOutcome::Snapshot {
            reason: SnapshotReason::NoCursor
        }
    );
    assert_eq!(response.server.project_id, PROJECT_ID.to_string());
    assert_eq!(
        protocol_client
            .intake(WireMessage::HandshakeResponse(response))
            .unwrap(),
        Intake::Handshake
    );
    let snapshot = transport.receive();
    assert!(matches!(snapshot, WireMessage::Snapshot(_)));
    assert_eq!(
        protocol_client.intake(snapshot).unwrap(),
        Intake::SnapshotApplied
    );
    // Every project scene's layout follows (Protocol 2.35).
    while protocol_client.state() != &ConnectionState::Ready {
        protocol_client.intake(transport.receive()).unwrap();
    }

    let heartbeat = protocol_client.queue_heartbeat(1_234).unwrap();
    assert!(heartbeat.last_applied.is_some());
    assert_eq!(
        protocol_client.pop_outbound(),
        Some(Outbound::Heartbeat(heartbeat.clone()))
    );
    transport.send(&WireMessage::Heartbeat(heartbeat));
    let acknowledgement = transport.receive();
    assert!(matches!(
        acknowledgement,
        WireMessage::HeartbeatAcknowledgement(_)
    ));
    assert_eq!(
        protocol_client.intake(acknowledgement).unwrap(),
        Intake::HeartbeatAcknowledged
    );
    assert_fade_runtime_round_trip(&mut protocol_client, &mut transport);

    drop(transport);
    daemon.wait_success();
    let _ = protocol_client.transport_disconnected();
    protocol_client.start_connect().unwrap();

    let daemon = Daemon::start(&project_path);
    let mut transport = daemon.connect();
    let request = protocol_client.transport_connected().unwrap();
    let resume_cursor = request.resume_cursor.clone().unwrap();
    assert_eq!(resume_cursor.revision, 1);
    transport.send(&WireMessage::HandshakeRequest(request));
    let WireMessage::HandshakeResponse(response) = transport.receive() else {
        panic!("expected current resume response");
    };
    assert_eq!(
        response.outcome,
        HandshakeOutcome::Resume {
            cursor: resume_cursor
        }
    );
    assert_eq!(response.server.project_id, PROJECT_ID.to_string());
    protocol_client
        .intake(WireMessage::HandshakeResponse(response))
        .unwrap();
    assert_eq!(protocol_client.state(), &ConnectionState::Ready);

    drop(transport);
    daemon.wait_success();
}

#[test]
fn current_client_receives_structured_handshake_rejection() {
    let directory = TestDirectory::new("current-rejection");
    let project_path = directory.project_path();
    create_project(&project_path);
    let mut protocol_client = ProtocolClient::new(ClientConfig::new(
        "process-test",
        ClientType::Integration,
        Role::Replay,
        "rejected-client",
        project_id(),
    ))
    .unwrap();
    protocol_client.start_connect().unwrap();

    let daemon = Daemon::start(&project_path);
    let mut transport = daemon.connect();
    transport.send(&WireMessage::HandshakeRequest(
        protocol_client.transport_connected().unwrap(),
    ));
    let response = transport.receive();
    assert!(matches!(
        &response,
        WireMessage::HandshakeResponse(response)
            if matches!(
                &response.outcome,
                HandshakeOutcome::Rejected { error }
                    if error.code == "permission_denied"
            )
    ));
    assert!(matches!(
        protocol_client.intake(response),
        Err(ClientError::HandshakeRejected(error)) if error.code == "permission_denied"
    ));

    drop(transport);
    daemon.wait_success();
}

/// The daemon serves eight raw sessions at once. A ninth raw connection is
/// refused at once with a retryable `resource_exhausted` handshake rejection
/// (which fm-client reports as such) and closed, instead of waiting
/// unaccepted with no answer; once a session leaves, a new one is served.
/// A session that pipelines more commands than the daemon queues at once is
/// slowed by backpressure, never dropped: every command is answered in order.
#[test]
#[allow(clippy::too_many_lines)]
fn raw_sessions_beyond_the_bound_are_refused_and_pipelined_commands_answered() {
    const RAW_SESSIONS: usize = 8;
    const PIPELINED: usize = 40;

    let directory = TestDirectory::new("raw-session-bound");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let open = |daemon: &Daemon| {
        let client = daemon.connect();
        client
            .reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        client
    };
    let mut sessions: Vec<Client> = (0..RAW_SESSIONS)
        .map(|_| {
            let mut client = open(&daemon);
            assert!(!client.handshake(None).resume);
            client.receive_snapshot();
            client
        })
        .collect();

    let refuse = |daemon: &Daemon| {
        let mut refused = open(daemon);
        let mut protocol_client = ProtocolClient::new(ClientConfig::new(
            "process-test",
            ClientType::Integration,
            Role::Operator,
            "ninth-client",
            project_id(),
        ))
        .unwrap();
        protocol_client.start_connect().unwrap();
        let started = Instant::now();
        refused.send(&WireMessage::HandshakeRequest(
            protocol_client.transport_connected().unwrap(),
        ));
        let response = refused.receive();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the refusal took {:?}",
            started.elapsed()
        );
        assert!(
            matches!(
                &response,
                WireMessage::HandshakeResponse(response)
                    if matches!(
                        &response.outcome,
                        HandshakeOutcome::Rejected { error }
                            if error.code == "resource_exhausted" && error.retryable
                    )
            ),
            "{response:?}"
        );
        assert!(matches!(
            protocol_client.intake(response),
            Err(ClientError::HandshakeRejected(error))
                if error.code == "resource_exhausted" && error.retryable
        ));
        let mut line = String::new();
        assert_eq!(refused.reader.read_line(&mut line).unwrap(), 0, "{line}");
    };
    refuse(&daemon);
    // Refusals hold no session slot: a second one is refused the same way.
    refuse(&daemon);

    // One session leaves; a new connection is served once the daemon has
    // seen it go.
    drop(sessions.pop());
    let deadline = Instant::now() + Duration::from_secs(10);
    let replacement = loop {
        assert!(Instant::now() < deadline, "no raw session slot freed");
        let mut client = open(&daemon);
        client.send(&WireMessage::HandshakeRequest(HandshakeRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            build: "process-test".into(),
            client_type: ClientType::Integration,
            desired_role: Role::Operator,
            resume_cursor: None,
        }));
        let WireMessage::HandshakeResponse(response) = client.receive() else {
            panic!("expected a handshake response");
        };
        if matches!(response.outcome, HandshakeOutcome::Snapshot { .. }) {
            client.receive_snapshot();
            break client;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    sessions.push(replacement);

    // Far more commands than the daemon queues per session, in one write.
    let pipelining = sessions.last_mut().unwrap();
    let mut burst = String::new();
    for index in 0..PIPELINED {
        burst.push_str(
            &encode_line(&command(
                &format!("burst-{index}"),
                &format!("burst-key-{index}"),
                CommandPayload::Cut,
            ))
            .unwrap(),
        );
    }
    pipelining.writer.write_all(burst.as_bytes()).unwrap();
    for index in 0..PIPELINED {
        let result = pipelining.next_result();
        assert!(
            matches!(
                &result,
                CommandResult::Accepted { id, .. } if *id == format!("burst-{index}")
            ),
            "{result:?}"
        );
    }

    drop(sessions);
    daemon.stop();
}

#[test]
#[allow(clippy::too_many_lines)]
fn remote_input_rename_is_authorized_replicated_replay_safe_and_survives_restart() {
    let directory = TestDirectory::new("remote-input-rename");
    let project_path = directory.project_path();
    create_rename_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    let mut unauthorized = daemon.connect();
    unauthorized.handshake_as(Role::Operator, None);
    unauthorized.receive_snapshot();
    unauthorized.send(&command(
        "reorder-denied",
        "reorder-denied-key",
        CommandPayload::ReorderInputs {
            inputs: vec![input(2), input(1)],
        },
    ));
    assert!(matches!(
        unauthorized.next_result(),
        CommandResult::Rejected {
            code,
            current_revision: 0,
            ..
        } if code == "permission_denied"
    ));
    drop(unauthorized);

    let mut graphics = daemon.connect();
    graphics.handshake_as(Role::Graphics, None);
    graphics.receive_snapshot();
    graphics.send(&command(
        "rename-accepted",
        "rename-accepted-key",
        CommandPayload::RenameInput {
            input: input(1),
            name: "Camera Left".into(),
        },
    ));
    let accepted = graphics.receive();
    let WireMessage::CommandResult(CommandResult::Accepted {
        id,
        revision,
        scheduled_frame,
    }) = &accepted
    else {
        panic!("unexpected rename result: {accepted:?}");
    };
    assert_eq!(
        (id.as_str(), *revision, *scheduled_frame),
        ("rename-accepted", 1, Some(0))
    );
    assert!(matches!(
        graphics.receive(),
        WireMessage::Event(event)
            if event.cursor.revision == 1
                && matches!(
                    event.payload,
                    fm_protocol::EventPayload::InputRenamed { input: renamed, ref name }
                        if renamed == input(1) && name == "Camera Left"
                )
    ));

    assert!(matches!(
        graphics.receive(),
        WireMessage::RuntimeEvent(runtime)
            if runtime.revision == 1
                && runtime.generation == 1
                && matches!(
                    runtime.event,
                    RuntimeLifecycleEvent::Realized { ref domain, .. }
                        if domain == "project"
                )
    ));

    graphics.send(&command(
        "reorder-accepted",
        "reorder-accepted-key",
        CommandPayload::ReorderInputs {
            inputs: vec![input(2), input(1)],
        },
    ));
    assert!(matches!(
        graphics.next_result(),
        CommandResult::Accepted {
            id,
            revision: 2,
            scheduled_frame: Some(1),
        } if id == "reorder-accepted"
    ));
    assert!(matches!(
        graphics.receive(),
        WireMessage::Event(event)
            if event.cursor.revision == 2
                && matches!(
                    event.payload,
                    fm_protocol::EventPayload::InputOrderChanged { ref inputs }
                        if inputs == &vec![input(2), input(1)]
                )
    ));
    graphics.send(&command(
        "rename-replay",
        "rename-accepted-key",
        CommandPayload::RenameInput {
            input: input(1),
            name: "Replay must not apply".into(),
        },
    ));
    assert!(matches!(
        graphics.next_result(),
        CommandResult::Accepted {
            id,
            revision: 1,
            ..
        } if id == "rename-accepted"
    ));
    graphics.send(&command(
        "reorder-replay",
        "reorder-accepted-key",
        CommandPayload::ReorderInputs {
            inputs: vec![input(1), input(2)],
        },
    ));
    assert!(matches!(
        graphics.next_result(),
        CommandResult::Accepted {
            id,
            revision: 2,
            ..
        } if id == "reorder-accepted"
    ));
    drop(graphics);

    let mut snapshot_client = daemon.connect();
    let handshake = snapshot_client.handshake_as(Role::Graphics, None);
    assert_eq!(handshake.current_revision, 2);
    let snapshot = snapshot_client.receive_snapshot();
    assert_eq!(
        snapshot
            .inputs
            .iter()
            .map(|status| (status.input, status.name.as_str()))
            .collect::<Vec<_>>(),
        vec![(input(2), "Input 2"), (input(1), "Camera Left")]
    );
    drop(snapshot_client);
    daemon.stop();

    // The daemon was killed, not stopped: these revisions live in the journal
    // and only reach the manifest when the next daemon recovers them.
    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    let handshake = restarted.handshake_as(Role::Graphics, None);
    assert_eq!(handshake.current_revision, 2);
    let snapshot = restarted.receive_snapshot();
    assert_eq!(
        snapshot
            .inputs
            .iter()
            .map(|status| (status.input, status.name.as_str()))
            .collect::<Vec<_>>(),
        vec![(input(2), "Input 2"), (input(1), "Camera Left")]
    );
    drop(restarted);
    daemon.wait_success();

    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.position().revision, 2);
    assert_eq!(persisted.position().frames_rendered, 2);
    assert_eq!(persisted.idempotency_receipts().len(), 2);
    assert_eq!(
        persisted
            .project()
            .inputs()
            .iter()
            .map(|input| (input.id, input.name.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (domain_input(2), "Input 2"),
            (domain_input(1), "Camera Left")
        ]
    );
    assert_eq!(
        persisted
            .project()
            .input_audio_strips()
            .iter()
            .find(|strip| strip.input == domain_input(1))
            .unwrap()
            .state
            .gain
            .get(),
        -1_000
    );
    assert_eq!(
        persisted
            .project()
            .input_audio_strips()
            .iter()
            .find(|strip| strip.input == domain_input(2))
            .unwrap()
            .state
            .gain
            .get(),
        -2_000
    );
}

/// The next durable event, skipping runtime and other records.
fn next_event_payload(client: &mut Client) -> fm_protocol::EventPayload {
    loop {
        if let WireMessage::Event(event) = client.receive() {
            return event.payload;
        }
    }
}

fn create_two_output_project(path: &Path) {
    create_two_output_project_from(path, canonical_project());
}

fn create_two_output_project_from(path: &Path, mut project: Project) {
    project.add_output(Output {
        id: output_id(2),
        name: "Confidence output".into(),
        video_source: scene_id(1),
        audio_source: bus_id(1),
        startup: StartupPolicy::ReconcileDesiredState,
        required_capabilities: vec!["simulation.output".into()],
    });
    let project = StoredProject::from_project(
        project,
        RuntimeRouting {
            desired_program_id: Some(domain_input(1)),
            realized_program_id: Some(domain_input(1)),
            desired_preview_id: Some(domain_input(2)),
            realized_preview_id: Some(domain_input(2)),
        },
        ProjectPosition {
            revision: 0,
            state_epoch: 1,
            event_sequence: 0,
            frames_rendered: 0,
            runtime_generation: 0,
            clock_time_nanos: 0,
        },
        Vec::new(),
    )
    .unwrap();
    ProjectStore::new(path).unwrap().save(&project).unwrap();
}

/// SW-004: Fade to Black fades only the outputs chosen for it. Excluding an
/// output is an accepted, replicated project edit, an unknown output is
/// refused, a later Fade to Black still runs, and the choice survives a
/// restart.
#[test]
#[allow(clippy::too_many_lines)]
fn fade_to_black_excludes_an_unselected_output_and_survives_restart() {
    let directory = TestDirectory::new("ftb-outputs");
    let project_path = directory.project_path();
    create_two_output_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Operator, None);
    let snapshot = client.receive_snapshot();
    assert_eq!(snapshot.fade_to_black_excluded_outputs, Vec::new());

    let confidence = fm_protocol::WireOutputId::from_domain(output_id(2));
    client.send(&command(
        "ftb-output",
        "ftb-output-key",
        CommandPayload::SetFadeToBlackOutput {
            output: confidence,
            affected: false,
        },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { id, revision: 1, .. } if id == "ftb-output"
    ));
    assert_eq!(
        next_event_payload(&mut client),
        fm_protocol::EventPayload::FadeToBlackOutputChanged {
            output: confidence,
            affected: false,
        }
    );

    client.send(&command(
        "ftb-unknown",
        "ftb-unknown-key",
        CommandPayload::SetFadeToBlackOutput {
            output: fm_protocol::WireOutputId::from_domain(output_id(9)),
            affected: false,
        },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Rejected { code, current_revision: 1, .. } if code == "not_found"
    ));

    client.send(&command(
        "ftb-on",
        "ftb-on-key",
        CommandPayload::FadeToBlack {
            active: true,
            duration_frames: 1,
        },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { id, revision: 2, .. } if id == "ftb-on"
    ));
    drop(client);

    let mut observer = daemon.connect();
    observer.handshake_as(Role::Viewer, None);
    let snapshot = observer.receive_snapshot();
    assert_eq!(snapshot.fade_to_black_excluded_outputs, vec![confidence]);
    assert!(!fm_protocol::fade_to_black_affects(
        &snapshot.fade_to_black_excluded_outputs,
        confidence
    ));
    assert!(fm_protocol::fade_to_black_affects(
        &snapshot.fade_to_black_excluded_outputs,
        fm_protocol::WireOutputId::from_domain(output_id(1))
    ));
    drop(observer);
    daemon.stop();

    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    restarted.handshake_as(Role::Viewer, None);
    let snapshot = restarted.receive_snapshot();
    assert_eq!(snapshot.fade_to_black_excluded_outputs, vec![confidence]);
    drop(restarted);
    daemon.wait_success();

    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert!(!persisted.project().fade_to_black_affects(output_id(2)));
    assert!(persisted.project().fade_to_black_affects(output_id(1)));
}

/// SW-004, Protocol 2.48: an output's own Fade-to-Black duration and the
/// curve are accepted, replicated project edits that survive a restart; an
/// unknown output is refused (a zero duration cannot be encoded). A manual
/// T-bar runs a MORE mix (Cube Zoom) forward, back, and to commit, and a
/// Stinger with no configured slot is refused.
#[test]
#[allow(clippy::too_many_lines)]
fn fade_to_black_timing_and_a_more_kind_t_bar_round_trip_through_the_daemon() {
    let directory = TestDirectory::new("ftb-timing");
    let project_path = directory.project_path();
    create_two_output_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Operator, None);
    let snapshot = client.receive_snapshot();
    assert_eq!(snapshot.fade_to_black_output_durations, Vec::new());
    assert_eq!(
        snapshot.fade_to_black_curve,
        fm_protocol::FadeToBlackCurve::Linear
    );

    let confidence = fm_protocol::WireOutputId::from_domain(output_id(2));
    for (id, payload, event, revision) in [
        (
            "ftb-duration",
            CommandPayload::SetFadeToBlackOutputDuration {
                output: confidence,
                duration_frames: Some(45),
            },
            fm_protocol::EventPayload::FadeToBlackOutputDurationChanged {
                output: confidence,
                duration_frames: Some(45),
            },
            1,
        ),
        (
            "ftb-curve",
            CommandPayload::SetFadeToBlackCurve {
                curve: fm_protocol::FadeToBlackCurve::Ease,
            },
            fm_protocol::EventPayload::FadeToBlackCurveChanged {
                curve: fm_protocol::FadeToBlackCurve::Ease,
            },
            2,
        ),
    ] {
        client.send(&command(id, id, payload));
        assert!(matches!(
            client.next_result(),
            CommandResult::Accepted { id: accepted, revision: at, .. }
                if accepted == id && at == revision
        ));
        assert_eq!(next_event_payload(&mut client), event);
    }
    for (id, payload, code) in [
        (
            "ftb-unknown",
            CommandPayload::SetFadeToBlackOutputDuration {
                output: fm_protocol::WireOutputId::from_domain(output_id(9)),
                duration_frames: Some(45),
            },
            "not_found",
        ),
        (
            "tbar-stinger",
            CommandPayload::StartManualTransition {
                kind: ManualTransitionKind::Stinger {
                    slot: fm_protocol::WireStingerSlotId::new(1).unwrap(),
                    duration_frames: 20,
                },
            },
            "not_found",
        ),
    ] {
        client.send(&command(id, id, payload));
        assert!(
            matches!(
                client.next_result(),
                CommandResult::Rejected { code: refused, current_revision: 2, .. }
                    if refused == code
            ),
            "{id}"
        );
    }

    // The T-bar scrubs a MORE mix forward and back, then commits.
    for (id, payload, revision) in [
        (
            "tbar-start",
            CommandPayload::StartManualTransition {
                kind: ManualTransitionKind::CubeZoom,
            },
            3,
        ),
        (
            "tbar-forward",
            CommandPayload::SetManualTransitionPosition {
                position: ManualTransitionPosition::new(7_500).unwrap(),
            },
            4,
        ),
        (
            "tbar-back",
            CommandPayload::SetManualTransitionPosition {
                position: ManualTransitionPosition::new(2_500).unwrap(),
            },
            5,
        ),
    ] {
        client.send(&command(id, id, payload));
        assert!(
            matches!(
                client.next_result(),
                CommandResult::Accepted { revision: at, .. } if at == revision
            ),
            "{id}"
        );
    }
    drop(client);

    let mut observer = daemon.connect();
    observer.handshake_as(Role::Viewer, None);
    let snapshot = observer.receive_snapshot();
    assert_eq!(
        snapshot.fade_to_black_output_durations,
        vec![(confidence, 45)]
    );
    assert_eq!(
        snapshot.fade_to_black_curve,
        fm_protocol::FadeToBlackCurve::Ease
    );
    assert!(matches!(
        snapshot.desired_manual_transition,
        ManualTransitionStatus::Active(desired)
            if desired.kind == ManualTransitionKind::CubeZoom
                && desired.position.basis_points() == 2_500
    ));
    drop(observer);

    let mut operator = daemon.connect();
    operator.handshake_as(Role::Operator, None);
    operator.receive_snapshot();
    operator.send(&command(
        "tbar-commit",
        "tbar-commit",
        CommandPayload::CommitManualTransition,
    ));
    assert!(matches!(
        operator.next_result(),
        CommandResult::Accepted { revision: 6, .. }
    ));
    drop(operator);
    daemon.stop();

    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    restarted.handshake_as(Role::Viewer, None);
    let snapshot = restarted.receive_snapshot();
    assert_eq!(
        snapshot.fade_to_black_output_durations,
        vec![(confidence, 45)]
    );
    assert_eq!(
        snapshot.fade_to_black_curve,
        fm_protocol::FadeToBlackCurve::Ease
    );
    assert_eq!(
        snapshot.desired_manual_transition,
        ManualTransitionStatus::Inactive
    );
    drop(restarted);
    daemon.wait_success();

    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(
        persisted
            .project()
            .fade_to_black_output_durations()
            .get(&output_id(2)),
        Some(&45)
    );
    assert_eq!(
        persisted.project().fade_to_black_curve(),
        fm_types::FadeToBlackCurve::Ease
    );
    assert_eq!(
        persisted.runtime_manual_transitions(),
        fm_persistence::RuntimeManualTransitions::default()
    );
}

/// AU-011, Protocol 2.68: a simulated daemon does not capture system audio,
/// so it answers each device list request, by its own request id, that it
/// lists nothing, and the session stays usable. Only a session that may edit
/// the project is answered.
#[test]
fn a_simulated_daemon_lists_no_system_audio_devices() {
    let directory = TestDirectory::new("system-audio-devices");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Graphics, None);
    client.receive_snapshot();
    for request_id in ["devices-1", "devices-2"] {
        client.send(&WireMessage::SystemAudioDevicesRequest(
            fm_protocol::SystemAudioDevicesRequest {
                request_id: request_id.into(),
            },
        ));
        let answer = loop {
            if let WireMessage::SystemAudioDevices(answer) = client.receive() {
                break answer;
            }
        };
        assert_eq!(answer.request_id, request_id);
        assert_eq!(
            answer.inventory,
            fm_protocol::SystemAudioInventory::unsupported()
        );
    }
}

/// AU-001, Protocol 2.102: a simulated daemon lists its fixed headphone
/// output devices, by each request's own id, so a picker works without
/// hardware.
#[test]
fn a_simulated_daemon_lists_its_fixed_output_devices() {
    let directory = TestDirectory::new("audio-output-devices");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Graphics, None);
    client.receive_snapshot();
    for request_id in ["outputs-1", "outputs-2"] {
        client.send(&WireMessage::AudioOutputDevicesRequest(
            fm_protocol::AudioOutputDevicesRequest {
                request_id: request_id.into(),
            },
        ));
        let answer = loop {
            if let WireMessage::AudioOutputDevices(answer) = client.receive() {
                break answer;
            }
        };
        assert_eq!(answer.request_id, request_id);
        assert_eq!(
            answer.inventory,
            fm_protocol::AudioOutputInventory::simulated()
        );
    }
}

/// The server's device inventories (capture devices, displays, system audio
/// and headphone output devices) and a presentation's slide list and page notes are not shown to
/// a tally viewer: each request is refused by its own request id
/// (`permission_denied`). An operator, who steps presentations, is shown a
/// slide list but no device inventory.
#[test]
fn inventories_and_presentation_content_are_refused_to_a_viewer() {
    let directory = TestDirectory::new("inventory-roles");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let requests = |prefix: &str| {
        let id = |name: &str| format!("{prefix}-{name}");
        vec![
            WireMessage::CaptureDevicesRequest(fm_protocol::CaptureDevicesRequest {
                request_id: id("capture"),
            }),
            WireMessage::DisplayInventoryRequest(fm_protocol::DisplayInventoryRequest {
                request_id: id("displays"),
            }),
            WireMessage::SystemAudioDevicesRequest(fm_protocol::SystemAudioDevicesRequest {
                request_id: id("audio"),
            }),
            WireMessage::AudioOutputDevicesRequest(fm_protocol::AudioOutputDevicesRequest {
                request_id: id("outputs"),
            }),
            WireMessage::SlideshowSlidesRequest(fm_protocol::SlideshowSlidesRequest {
                request_id: id("slides"),
                input: input(1),
                offset: 0,
                limit: 8,
            }),
            WireMessage::PagedPageRequest(fm_protocol::PagedPageRequest {
                request_id: id("page"),
                input: input(1),
                page: 1,
                thumbnail: false,
            }),
        ]
    };
    let refused = |client: &mut Client| loop {
        match client.receive() {
            WireMessage::Error(error) => {
                assert_eq!(error.error.code, "permission_denied");
                break error.request_id.unwrap();
            }
            message @ (WireMessage::CaptureDevices(_)
            | WireMessage::DisplayInventory(_)
            | WireMessage::SystemAudioDevices(_)
            | WireMessage::AudioOutputDevices(_)
            | WireMessage::SlideshowSlides(_)
            | WireMessage::PagedPage(_)) => panic!("answered: {message:?}"),
            _ => {}
        }
    };

    let mut viewer = daemon.connect();
    viewer.handshake_as(Role::Viewer, None);
    viewer.receive_snapshot();
    for request in requests("viewer") {
        viewer.send(&request);
    }
    for name in ["capture", "displays", "audio", "outputs", "slides", "page"] {
        assert_eq!(refused(&mut viewer), format!("viewer-{name}"));
    }

    let mut operator = daemon.connect();
    operator.handshake_as(Role::Operator, None);
    operator.receive_snapshot();
    let [capture, displays, audio, outputs, slides, ..] =
        <[WireMessage; 6]>::try_from(requests("op")).unwrap();
    for request in [&capture, &displays, &audio, &outputs] {
        operator.send(request);
    }
    for name in ["capture", "displays", "audio", "outputs"] {
        assert_eq!(refused(&mut operator), format!("op-{name}"));
    }
    operator.send(&slides);
    loop {
        match operator.receive() {
            WireMessage::SlideshowSlides(answer) => {
                assert_eq!(answer.request_id, "op-slides");
                break;
            }
            WireMessage::Error(error) => panic!("an operator was refused: {error:?}"),
            _ => {}
        }
    }
}

/// IN-011: a simulated daemon stands in for a desktop. It answers each
/// target list request, by its own request id, with its simulated screen
/// and two application windows, and accepts a window capture input added
/// live with its application's audio, which the snapshot lists with its
/// configuration (and the audio off, since nothing is captured).
#[test]
fn a_simulated_daemon_lists_simulated_capture_targets_and_adds_a_window_capture() {
    use fm_protocol::{
        ScreenCaptureAudio, ScreenCaptureAudioState, ScreenCaptureConfig, ScreenCaptureTarget,
        ScreenCaptureTargetsRequest, WindowRule,
    };

    let directory = TestDirectory::new("screen-capture-targets");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Admin, None);
    client.receive_snapshot();
    for request_id in ["targets-1", "targets-2"] {
        client.send(&WireMessage::ScreenCaptureTargetsRequest(
            ScreenCaptureTargetsRequest {
                request_id: request_id.into(),
            },
        ));
        let answer = loop {
            if let WireMessage::ScreenCaptureTargets(answer) = client.receive() {
                break answer;
            }
        };
        assert_eq!(answer.request_id, request_id);
        assert!(answer.inventory.supported);
        assert_eq!(answer.inventory.backend, "simulated");
        assert_eq!(answer.inventory.screens.len(), 1);
        assert_eq!(answer.inventory.windows.len(), 2);
    }

    let config = ScreenCaptureConfig {
        audio: ScreenCaptureAudio::Application,
        ..ScreenCaptureConfig::new(ScreenCaptureTarget::Window(WindowRule::exact(
            "Slides",
            "Keynote deck",
            Some(1),
        )))
    };
    client.send(&command(
        "add-slides",
        "add-slides-key",
        CommandPayload::AddInput {
            input: input(7),
            name: "Slides".into(),
            source: fm_protocol::LiveInputSource::ScreenCapture(Box::new(config.clone())),
        },
    ));
    let added = loop {
        match client.receive() {
            WireMessage::Event(event) => break event,
            WireMessage::CommandResult(result) => {
                assert!(
                    matches!(result, CommandResult::Accepted { .. }),
                    "{result:?}"
                );
            }
            _ => {}
        }
    };
    assert!(matches!(
        added.payload,
        EventPayload::InputAdded { input: id, screen_capture: Some(ref added), .. }
            if id == input(7) && **added == config
    ));
    let snapshot = snapshot_of(&daemon, Role::Viewer);
    let [entry] = snapshot.screen_capture_inputs.as_slice() else {
        panic!("{:?}", snapshot.screen_capture_inputs);
    };
    assert_eq!(entry.input, input(7));
    assert_eq!(entry.config, config);
    assert_eq!(entry.status.audio, ScreenCaptureAudioState::Off);
}

/// IN-011, Protocol 2.85: a screen capture pick request needs
/// `edit_project` and a screen capture input; an accepted one has no reply
/// (on a simulated daemon nothing captures, so nothing restarts).
#[test]
fn screen_capture_pick_requests_are_authorized_and_checked() {
    use fm_protocol::{ScreenCaptureConfig, ScreenCapturePickRequest, ScreenCaptureTarget};

    let directory = TestDirectory::new("screen-capture-pick");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut admin = daemon.connect();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    admin.send(&command(
        "add-screen",
        "add-screen-key",
        CommandPayload::AddInput {
            input: input(7),
            name: "Screen".into(),
            source: fm_protocol::LiveInputSource::ScreenCapture(Box::new(
                ScreenCaptureConfig::new(ScreenCaptureTarget::Screen { index: 0 }),
            )),
        },
    ));
    loop {
        if let WireMessage::CommandResult(result) = admin.receive() {
            assert!(
                matches!(result, CommandResult::Accepted { .. }),
                "{result:?}"
            );
            break;
        }
    }
    let pick = |request_id: &str, id: u128| {
        WireMessage::ScreenCapturePickRequest(ScreenCapturePickRequest {
            request_id: request_id.into(),
            input: input(id),
        })
    };
    // Accepted: no reply, so the next answer is the list that follows.
    admin.send(&pick("pick-1", 7));
    admin.send(&WireMessage::ScreenCaptureTargetsRequest(
        fm_protocol::ScreenCaptureTargetsRequest {
            request_id: "after-pick".into(),
        },
    ));
    loop {
        match admin.receive() {
            WireMessage::ScreenCaptureTargets(answer) => {
                assert_eq!(answer.request_id, "after-pick");
                break;
            }
            WireMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
    }
    admin.send(&pick("pick-2", 99));
    let refused = loop {
        if let WireMessage::Error(error) = admin.receive() {
            break error;
        }
    };
    assert_eq!(refused.request_id.as_deref(), Some("pick-2"));
    assert_eq!(refused.error.code, "not_screen_capture");

    let mut viewer = daemon.connect();
    viewer.handshake_as(Role::Viewer, None);
    viewer.receive_snapshot();
    viewer.send(&pick("pick-3", 7));
    let refused = loop {
        if let WireMessage::Error(error) = viewer.receive() {
            break error;
        }
    };
    assert_eq!(refused.request_id.as_deref(), Some("pick-3"));
    assert_eq!(refused.error.code, "permission_denied");
}

/// OR-011, Protocol 2.42: a daemon without a display presenter keeps
/// display-output slots as replicated, validated project configuration;
/// every configured slot waits with `no-presenter`, the inventory says
/// there is no presenter, and the slots survive a restart.
#[test]
#[allow(clippy::too_many_lines)]
fn display_output_slots_without_a_presenter_wait_and_survive_restart() {
    let directory = TestDirectory::new("display-outputs");
    let project_path = directory.project_path();
    create_two_output_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Admin, None);
    let snapshot = client.receive_snapshot();
    assert_eq!(snapshot.display_outputs, Vec::new());
    assert_eq!(snapshot.display_output_states, Vec::new());

    client.send(&WireMessage::DisplayInventoryRequest(
        fm_protocol::DisplayInventoryRequest {
            request_id: "inventory".into(),
        },
    ));
    let inventory = loop {
        if let WireMessage::DisplayInventory(reply) = client.receive() {
            assert_eq!(reply.request_id, "inventory");
            break reply.inventory;
        }
    };
    assert!(!inventory.presenter);
    assert_eq!(inventory.displays, Vec::new());

    let two = fm_protocol::DisplayOutputSlot::new(2).unwrap();
    let config: fm_protocol::DisplayOutputConfig = format!(
        "display=name:Studio Left,source=output:{},mode=1920x1080@59940,scaling=fill,hdr=auto",
        output_id(2)
    )
    .parse()
    .unwrap();
    client.send(&command(
        "display-set",
        "display-set-key",
        CommandPayload::SetDisplayOutput {
            slot: two,
            config: Box::new(config.clone()),
        },
    ));
    let result = client.next_result();
    assert!(
        matches!(&result, CommandResult::Accepted { id, revision: 1, .. } if id == "display-set"),
        "{result:?}"
    );
    assert_eq!(
        next_event_payload(&mut client),
        EventPayload::DisplayOutputChanged {
            slot: two,
            config: Some(Box::new(config.clone())),
        }
    );

    // The same display in slot 1 and an unknown output are refused.
    for (id, spec, code) in [
        ("display-dup", "display=name:Studio Left", "conflict"),
        (
            "display-unknown",
            "display=index:3,source=output:9",
            "not_found",
        ),
    ] {
        client.send(&command(
            id,
            &format!("{id}-key"),
            CommandPayload::SetDisplayOutput {
                slot: fm_protocol::DisplayOutputSlot::new(1).unwrap(),
                config: Box::new(spec.parse().unwrap()),
            },
        ));
        assert!(matches!(
            client.next_result(),
            CommandResult::Rejected { code: rejected, current_revision: 1, .. } if rejected == code
        ));
    }
    drop(client);

    let mut observer = daemon.connect();
    observer.handshake_as(Role::Viewer, None);
    let snapshot = observer.receive_snapshot();
    assert_eq!(
        snapshot.display_outputs,
        vec![fm_protocol::DisplayOutputEntry {
            slot: two,
            config: config.clone(),
        }]
    );
    assert_eq!(
        snapshot.display_output_states,
        vec![fm_protocol::DisplayOutputStatus {
            slot: two,
            state: fm_protocol::WireDisplayOutputState::Waiting(
                fm_protocol::WaitReason::NoPresenter
            ),
        }]
    );
    drop(observer);
    daemon.stop();

    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    restarted.handshake_as(Role::Viewer, None);
    let snapshot = restarted.receive_snapshot();
    assert_eq!(snapshot.display_outputs.len(), 1);
    assert_eq!(snapshot.display_outputs[0].config, config);
    drop(restarted);
    daemon.wait_success();

    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.project().display_output(two), Some(&config));
}

/// OR-011: Studio supervises its daemon with
/// `--display-presenter-if-available`. Without a window system (or in a
/// build without display surfaces) that daemon still serves, and its slots
/// wait with `no-presenter` instead of the daemon failing to start. The
/// presenter always runs native media, so the project's inputs are silent;
/// on a machine whose window system does open the presenter (a logged-in
/// macOS session) the fallback is not exercised and the test says so.
#[test]
fn a_daemon_whose_presenter_cannot_open_serves_with_slots_waiting() {
    let directory = TestDirectory::new("presenter-fallback");
    let project_path = directory.project_path();
    create_two_output_project_from(&project_path, canonical_project_for_native());
    let mut child = ProcessCommand::new(env!("CARGO_BIN_EXE_freemixd"))
        .arg("serve")
        .arg(&project_path)
        .args([
            "--listen",
            "127.0.0.1:0",
            "--display-presenter-if-available",
        ])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = read_startup_lines(&mut child, 1);
    let readiness = match lines[0].parse::<ReadinessRecord>() {
        Ok(readiness) => readiness,
        Err(error) => startup_failure(&mut child, &lines, &error.to_string(), None),
    };
    let mut daemon = Daemon {
        child: Some(child),
        address: readiness.address,
        project_id: readiness.project_id,
    };

    let mut client = daemon.connect();
    client.handshake_as(Role::Admin, None);
    let _ = client.receive_snapshot();
    let one = fm_protocol::DisplayOutputSlot::new(1).unwrap();
    client.send(&command(
        "display-set",
        "display-set-key",
        CommandPayload::SetDisplayOutput {
            slot: one,
            config: Box::new("display=index:0,source=preview".parse().unwrap()),
        },
    ));
    let result = client.next_result();
    assert!(
        matches!(&result, CommandResult::Accepted { id, .. } if id == "display-set"),
        "{result:?}"
    );
    drop(client);

    let mut observer = daemon.connect();
    observer.handshake_as(Role::Viewer, None);
    let snapshot = observer.receive_snapshot();
    let states = snapshot.display_output_states;
    drop(observer);

    let mut child = daemon.child.take().unwrap();
    assert!(terminate_child(&mut child), "daemon did not stop");
    let stderr = child_stderr(&mut child);
    let presenter_unavailable =
        stderr.contains("FREEMIXD_DISPLAY_PRESENTER\tv=1\tstate=unavailable\terror=");
    if cfg!(feature = "display-surface") && !presenter_unavailable {
        // The presenter opened, so the fallback was not exercised. (Its
        // slot may still read `no-presenter` here: the windowed presenter
        // applies an edit on its event loop, and the slot is reported
        // waiting until then.)
        eprintln!(
            "presenter fallback skipped: the presenter opened on this window system ({states:?})"
        );
        return;
    }
    assert!(
        !presenter_unavailable || cfg!(feature = "display-surface"),
        "{stderr}"
    );
    assert_eq!(
        states,
        vec![fm_protocol::DisplayOutputStatus {
            slot: one,
            state: fm_protocol::WireDisplayOutputState::Waiting(
                fm_protocol::WaitReason::NoPresenter
            ),
        }]
    );
}

/// AU-001: strip labels and VCA groups are replicated project state; a
/// muted group is reported for its member strips and survives a restart, as
/// do the PFL solo mode, a nested group's parent, and a group solo
/// (Protocol 2.44); a parent that would close a cycle is refused.
#[test]
#[allow(clippy::too_many_lines)]
fn strip_labels_and_group_mute_replicate_to_members_and_survive_restart() {
    let directory = TestDirectory::new("mixer-groups");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Operator, None);
    client.receive_snapshot();

    let operations = [
        fm_protocol::AudioMixerOperation::SetLabel {
            input: input(1),
            label: "Host Mic".into(),
        },
        fm_protocol::AudioMixerOperation::SetGroup {
            input: input(1),
            group: Some(2),
        },
        fm_protocol::AudioMixerOperation::SetGroup {
            input: input(3),
            group: Some(2),
        },
        fm_protocol::AudioMixerOperation::RenameGroup {
            group: 2,
            name: "Mics".into(),
        },
        fm_protocol::AudioMixerOperation::SetGroupLevel {
            group: 2,
            gain_millidb: -6_000,
            muted: true,
        },
        fm_protocol::AudioMixerOperation::SetSoloMode {
            mode: fm_protocol::AudioSoloMode::Pfl,
        },
        fm_protocol::AudioMixerOperation::SetGroupParent {
            group: 2,
            parent: Some(4),
        },
        fm_protocol::AudioMixerOperation::SetGroupSolo {
            group: 4,
            soloed: true,
        },
    ];
    for (index, operation) in operations.iter().enumerate() {
        let id = format!("mixer-{index}");
        client.send(&command(
            &id,
            &format!("{id}-key"),
            CommandPayload::AudioMixer(operation.clone()),
        ));
        let revision = u64::try_from(index + 1).unwrap();
        assert!(matches!(
            client.next_result(),
            CommandResult::Accepted { id: accepted, revision: got, .. }
                if accepted == id && got == revision
        ));
        assert_eq!(
            next_event_payload(&mut client),
            fm_protocol::EventPayload::AudioMixerChanged(operation.clone())
        );
    }
    client.send(&command(
        "mixer-bad-group",
        "mixer-bad-group-key",
        CommandPayload::AudioMixer(fm_protocol::AudioMixerOperation::SetGroup {
            input: input(9),
            group: Some(1),
        }),
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Rejected {
            current_revision: 8,
            ..
        }
    ));
    client.send(&command(
        "mixer-cycle",
        "mixer-cycle-key",
        CommandPayload::AudioMixer(fm_protocol::AudioMixerOperation::SetGroupParent {
            group: 4,
            parent: Some(2),
        }),
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Rejected {
            current_revision: 8,
            ..
        }
    ));
    drop(client);

    let assert_snapshot = |snapshot: &fm_protocol::SnapshotMessage| {
        let group_of = |value: u128| {
            snapshot
                .input_audio_strips
                .iter()
                .find(|strip| strip.input == input(value))
                .unwrap()
                .group
        };
        assert_eq!(
            (group_of(1), group_of(2), group_of(3)),
            (Some(2), None, Some(2))
        );
        let group = &snapshot.audio_mixer.groups[1];
        assert_eq!(
            (group.name.as_str(), group.gain_millidb, group.muted),
            ("Mics", -6_000, true)
        );
        assert_eq!(snapshot.audio_mixer.label(input(1)), "Host Mic");
        assert_eq!(snapshot.audio_mixer.label(input(2)), "");
        assert_eq!(
            snapshot.audio_mixer.solo_mode,
            fm_protocol::AudioSoloMode::Pfl
        );
        assert_eq!(group.parent, Some(4));
        assert!(snapshot.audio_mixer.groups[3].soloed);
        assert!(snapshot.audio_mixer.group_chain_soloed(Some(2)));
    };
    let mut observer = daemon.connect();
    observer.handshake_as(Role::Viewer, None);
    assert_snapshot(&observer.receive_snapshot());
    drop(observer);
    daemon.stop();

    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    restarted.handshake_as(Role::Viewer, None);
    assert_snapshot(&restarted.receive_snapshot());
    drop(restarted);
    daemon.wait_success();

    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    let project = persisted.project();
    let group = fm_model::AudioGroupNumber::new(2).unwrap();
    assert_eq!(project.input_audio_group(domain_input(1)), Some(group));
    assert_eq!(project.input_audio_group(domain_input(3)), Some(group));
    assert_eq!(project.input_audio_label(domain_input(1)), Some("Host Mic"));
    let stored = project.audio_groups().get(group);
    assert_eq!((stored.gain.get(), stored.muted), (-6_000, true));
    assert_eq!(stored.parent, fm_model::AudioGroupNumber::new(4));
    assert!(
        project
            .audio_groups()
            .get(fm_model::AudioGroupNumber::new(4).unwrap())
            .soloed
    );
    assert_eq!(project.audio_solo_mode(), fm_model::AudioSoloMode::Pfl);
}

/// The loudness reset (Protocol 2.92, AU-005) is an operator's live
/// audio command: accepted and announced for Master and an input, refused
/// for an unknown input without moving the revision, and journaled, so a
/// restarted daemon replays it to the same revision and show state.
#[test]
fn loudness_resets_are_journaled_and_replay_to_the_same_revision() {
    let directory = TestDirectory::new("loudness-reset");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Operator, None);
    let before = client.receive_snapshot();

    let operations = [
        fm_protocol::AudioMixerOperation::ResetLoudness {
            target: fm_protocol::AudioDspTarget::Master,
        },
        fm_protocol::AudioMixerOperation::ResetLoudness {
            target: fm_protocol::AudioDspTarget::Input(input(2)),
        },
    ];
    for (index, operation) in operations.iter().enumerate() {
        let id = format!("loudness-{index}");
        client.send(&command(
            &id,
            &format!("{id}-key"),
            CommandPayload::AudioMixer(operation.clone()),
        ));
        let revision = u64::try_from(index + 1).unwrap();
        assert!(matches!(
            client.next_result(),
            CommandResult::Accepted { id: accepted, revision: got, .. }
                if accepted == id && got == revision
        ));
        assert_eq!(
            next_event_payload(&mut client),
            fm_protocol::EventPayload::AudioMixerChanged(operation.clone())
        );
    }
    client.send(&command(
        "loudness-unknown",
        "loudness-unknown-key",
        CommandPayload::AudioMixer(fm_protocol::AudioMixerOperation::ResetLoudness {
            target: fm_protocol::AudioDspTarget::Input(input(9)),
        }),
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Rejected {
            current_revision: 2,
            ..
        }
    ));
    drop(client);
    daemon.stop();

    // Replay accepts both resets exactly as the live show did: the same
    // revision, and a show the resets left unchanged.
    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    restarted.handshake_as(Role::Viewer, None);
    let after = restarted.receive_snapshot();
    assert_eq!(after.revision, 2);
    assert_eq!(after.audio_mixer, before.audio_mixer);
    assert_eq!(after.input_audio_strips, before.input_audio_strips);
    drop(restarted);
    daemon.wait_success();
}

/// The simulated daemon has no audio render path, so its strip DSP is show
/// state (AU-005, Protocol 2.94): a chain with the delay stage on a strip
/// and on Master is accepted and announced, handed to a reconnecting
/// client in its snapshot and `audio_strip_dsp_state` record, undone, and
/// persisted across a restart.
#[test]
#[allow(clippy::too_many_lines)]
fn simulated_strip_dsp_with_the_delay_round_trips_undo_and_restart() {
    use fm_types::strip_dsp::{StripDsp, StripDspPreset};

    let directory = TestDirectory::new("simulated-strip-dsp");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    // Undo is a project edit: an Admin console sends it.
    let mut client = daemon.connect();
    client.handshake_as(Role::Admin, None);
    let before = client.receive_snapshot();
    assert_eq!(before.audio_mixer.master_dsp, StripDsp::DEFAULT);
    assert_eq!(before.audio_mixer.strip_dsp_states, 0);

    let mut voice = StripDspPreset::Voice.chain();
    voice.delay.enabled = true;
    voice.delay.delay_us = 40_000;
    let mut master = StripDspPreset::Master.chain();
    master.delay.enabled = true;
    master.delay.delay_us = 1_000_000;
    let mut edited = voice;
    edited.delay.delay_us = 120_500;
    let operations = [
        fm_protocol::AudioMixerOperation::SetStripDsp {
            target: fm_protocol::AudioDspTarget::Input(input(1)),
            chain: Box::new(voice),
            gesture: None,
        },
        fm_protocol::AudioMixerOperation::SetStripDsp {
            target: fm_protocol::AudioDspTarget::Master,
            chain: Box::new(master),
            gesture: None,
        },
        fm_protocol::AudioMixerOperation::SetStripDsp {
            target: fm_protocol::AudioDspTarget::Input(input(1)),
            chain: Box::new(edited),
            gesture: None,
        },
    ];
    for (index, operation) in operations.iter().enumerate() {
        let id = format!("dsp-{index}");
        client.send(&command(
            &id,
            &format!("{id}-key"),
            CommandPayload::AudioMixer(operation.clone()),
        ));
        let revision = u64::try_from(index + 1).unwrap();
        assert!(matches!(
            client.next_result(),
            CommandResult::Accepted { id: accepted, revision: got, .. }
                if accepted == id && got == revision
        ));
        assert_eq!(
            next_event_payload(&mut client),
            fm_protocol::EventPayload::AudioMixerChanged(operation.clone())
        );
    }
    // Undo takes the strip back to its 40 ms delay.
    client.send(&command(
        "dsp-undo",
        "dsp-undo-key",
        CommandPayload::Undo {
            expected_edit: None,
        },
    ));
    let undone = client.next_result();
    assert!(
        matches!(undone, CommandResult::Accepted { revision: 4, .. }),
        "{undone:?}"
    );
    drop(client);

    // A reconnecting client receives both chains.
    let strip_record = |client: &mut Client| loop {
        if let WireMessage::AudioStripDspState(state) = client.receive() {
            return state;
        }
    };
    let mut observer = daemon.connect();
    observer.handshake_as(Role::Viewer, None);
    let snapshot = observer.receive_snapshot();
    assert_eq!(snapshot.audio_mixer.master_dsp, master);
    assert_eq!(snapshot.audio_mixer.strip_dsp_states, 1);
    let record = strip_record(&mut observer);
    assert_eq!((record.input, record.chain), (input(1), voice));
    drop(observer);
    daemon.stop();

    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    restarted.handshake_as(Role::Viewer, None);
    let snapshot = restarted.receive_snapshot();
    assert_eq!(snapshot.audio_mixer.master_dsp, master);
    let record = strip_record(&mut restarted);
    assert_eq!((record.input, record.chain), (input(1), voice));
    drop(restarted);
    daemon.wait_success();

    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.project().master_audio_dsp(), &master);
    assert_eq!(
        persisted.project().input_audio_dsp(domain_input(1)),
        Some(&voice)
    );
}

/// `StreamStart` is an authorized transition-class command: its acceptance
/// publishes a durable event, an unknown target is rejected without state
/// change, and the desired running flag survives a kill plus journal recovery.
#[test]
#[allow(clippy::too_many_lines)]
fn stream_start_is_replicated_rejects_unknown_targets_and_survives_restart() {
    let directory = TestDirectory::new("stream-reconcile");
    let project_path = directory.project_path();
    create_stream_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake(None);
    let snapshot = client.receive_snapshot();
    assert_eq!(snapshot.streams.len(), 2);
    assert!(
        snapshot
            .streams
            .iter()
            .all(|stream| !stream.desired_running)
    );
    assert!(
        snapshot
            .streams
            .iter()
            .all(|stream| matches!(stream.realized, fm_protocol::StreamRealizedState::Stopped),)
    );

    client.send(&command(
        "stream-start",
        "stream-start-key",
        CommandPayload::StreamStart {
            target: stream_target(1),
        },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 1, .. }
    ));
    let WireMessage::Event(event) = client.receive() else {
        panic!("expected durable stream event after acceptance");
    };
    assert_eq!(event.cursor.revision, 1);
    let EventPayload::StreamsChanged { streams } = &event.payload else {
        panic!(
            "expected streams_changed durable event: {:?}",
            event.payload
        );
    };
    assert!(
        streams
            .iter()
            .find(|s| s.target == stream_target(1))
            .unwrap()
            .desired_running
    );
    assert!(
        !streams
            .iter()
            .find(|s| s.target == stream_target(2))
            .unwrap()
            .desired_running
    );

    client.send(&command(
        "stream-unknown",
        "stream-unknown-key",
        CommandPayload::StreamStart {
            target: stream_target(9),
        },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Rejected { ref code, current_revision: 1, .. } if code == "not_found"
    ));

    // The daemon is killed with the acknowledgement in hand and no checkpoint:
    // revision 1 exists only as a journal batch.
    drop(client);
    daemon.stop();
    assert_eq!(
        ProjectStore::new(&project_path)
            .unwrap()
            .load()
            .unwrap()
            .position()
            .revision,
        0
    );

    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    let handshake = restarted.handshake(None);
    assert_eq!(handshake.current_revision, 1);
    let snapshot = restarted.receive_snapshot();
    assert!(
        snapshot
            .streams
            .iter()
            .find(|stream| stream.target == stream_target(1))
            .expect("restarted snapshot keeps the stream inventory")
            .desired_running
    );
    assert!(
        !snapshot
            .streams
            .iter()
            .find(|stream| stream.target == stream_target(2))
            .expect("restarted snapshot keeps the stream inventory")
            .desired_running
    );
    drop(restarted);
    daemon.wait_success();

    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.position().revision, 1);
    let targets = persisted.project().stream_targets();
    assert_eq!(targets.len(), 2);
    assert!(targets[0].running());
    assert!(!targets[1].running());
}

#[test]
fn commands_survive_restart_resume_and_duplicate_replay() {
    let directory = TestDirectory::new("restart");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    let initial = client.handshake(None);
    assert!(!initial.resume);
    assert_eq!(initial.current_revision, 0);
    client.receive_snapshot();

    client.send(&command(
        "preview-command",
        "preview-key",
        CommandPayload::SelectPreview { input: input(3) },
    ));
    let first_after_command = client.receive();
    assert!(matches!(
        first_after_command,
        WireMessage::CommandResult(CommandResult::Accepted { revision: 1, .. })
    ));

    client.send(&command("cut-command", "cut-key", CommandPayload::Cut));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 2, .. }
    ));

    client.send(&command(
        "fade-command",
        "fade-key",
        CommandPayload::Fade { duration_frames: 4 },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 3, .. }
    ));
    drop(client);
    daemon.wait_success();

    let store = ProjectStore::new(&project_path).unwrap();
    let persisted = store.load().unwrap();
    assert_eq!(persisted.position().revision, 3);
    assert_eq!(persisted.position().event_sequence, 3);
    assert_eq!(persisted.position().runtime_generation, 3);
    assert_eq!(persisted.position().frames_rendered, 6);
    assert_eq!(persisted.position().clock_time_nanos, 200_000_000);
    assert_eq!(
        persisted.runtime_routing().desired_program_id,
        Some(domain_input(1))
    );
    assert_eq!(
        persisted.runtime_routing().realized_program_id,
        Some(domain_input(1))
    );
    assert_eq!(
        persisted.runtime_routing().desired_preview_id,
        Some(domain_input(3))
    );
    assert_eq!(
        persisted.runtime_routing().realized_preview_id,
        Some(domain_input(3))
    );
    assert_eq!(persisted.idempotency_receipts().len(), 3);
    assert_eq!(
        persisted.project().scenes()[0].layers[0].mask,
        Some(RectMask::new(100, 50, 1_000, 600).inverted(true))
    );
    let mut expected_project = canonical_project();
    expected_project.set_main_mix(MainMix::new(domain_input(1), domain_input(3)));
    assert_eq!(persisted.project(), &expected_project);

    let cursor = EventCursor {
        engine: initial.engine,
        revision: 3,
    };
    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    let resumed = client.handshake(Some(cursor));
    assert!(resumed.resume);
    assert_eq!(resumed.current_revision, 3);

    client.send(&command(
        "duplicate-command",
        "fade-key",
        CommandPayload::Cut,
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted {
            id,
            revision: 3,
            ..
        } if id == "fade-command"
    ));
    drop(client);
    daemon.wait_success();

    assert_eq!(store.load().unwrap(), persisted);
}

/// The whole point of the journal: a command the operator was told succeeded
/// must survive `SIGKILL`.
///
/// The daemon is killed with the acknowledgement already in the client's hand
/// and no chance to shut down, flush or checkpoint. The manifest is still at
/// revision 0 at that instant, so nothing here can pass because a file happened
/// to be written — the two revisions exist only as journal batches, and only
/// recovery can bring them back.
#[test]
fn acknowledged_commands_survive_sigkill_before_any_checkpoint() {
    let directory = TestDirectory::new("sigkill-durability");
    let project_path = directory.project_path();
    create_project(&project_path);
    let store = ProjectStore::new(&project_path).unwrap();

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    assert_eq!(client.handshake(None).current_revision, 0);
    client.receive_snapshot();

    client.send(&command(
        "killed-preview",
        "killed-preview-key",
        CommandPayload::SelectPreview { input: input(3) },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 1, .. }
    ));
    client.send(&command(
        "killed-cut",
        "killed-cut-key",
        CommandPayload::Cut,
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 2, .. }
    ));

    // Both acknowledgements are in hand. Kill the process outright.
    daemon.stop();

    // Nothing acknowledged is in the manifest, so the recovery below cannot be
    // reading a per-command manifest rewrite.
    assert_eq!(store.load().unwrap().position().revision, 0);
    let crashed = store.scan_journal().unwrap();
    assert_eq!(crashed.batches().len(), 2);
    assert_eq!(crashed.checkpoint_sequence(), 0);
    assert_eq!(crashed.observations(), []);

    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    assert_eq!(restarted.handshake(None).current_revision, 2);
    restarted.receive_snapshot();
    // The receipts came back too, so a client that retries after the crash is
    // answered from the original acceptance instead of cutting the show again.
    restarted.send(&command(
        "killed-cut-retry",
        "killed-cut-key",
        CommandPayload::Cut,
    ));
    assert!(matches!(
        restarted.next_result(),
        CommandResult::Accepted {
            id,
            revision: 2,
            ..
        } if id == "killed-cut"
    ));
    drop(restarted);
    daemon.wait_success();

    let persisted = store.load().unwrap();
    assert_eq!(persisted.position().revision, 2);
    assert_eq!(persisted.idempotency_receipts().len(), 2);
    // The cut swapped the preview selected at revision 1 onto program.
    assert_eq!(
        persisted.runtime_routing().realized_program_id,
        Some(domain_input(3))
    );
    assert_eq!(
        persisted.runtime_routing().desired_program_id,
        Some(domain_input(3))
    );
}

/// Group commit, measured: several clients pipelining commands at once share
/// journal appends (one disk sync per group, not per command), each client
/// is still answered in its own order, every revision is acknowledged once,
/// and every acknowledged command survives `SIGKILL`.
#[test]
fn several_clients_commands_share_journal_appends_and_survive_sigkill() {
    const CLIENTS: usize = 4;
    /// Below the daemon's 64-mutation checkpoint bound, so every command
    /// is still a journal batch when the daemon is killed.
    const COMMANDS: usize = 12;
    const TOTAL: usize = CLIENTS * COMMANDS;

    let directory = TestDirectory::new("group-commit");
    let project_path = directory.project_path();
    create_project(&project_path);
    let store = ProjectStore::new(&project_path).unwrap();
    let mut daemon =
        Daemon::start_with_env(&project_path, false, &[("FREEMIXD_JOURNAL_TRACE", "1")]);
    let mut clients: Vec<Client> = (0..CLIENTS)
        .map(|_| {
            let mut client = daemon.connect();
            client
                .reader
                .get_ref()
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            assert_eq!(client.handshake(None).current_revision, 0);
            client.receive_snapshot();
            client
        })
        .collect();

    // Every client sends all of its commands in one write.
    let started = Instant::now();
    for (index, client) in clients.iter_mut().enumerate() {
        let mut burst = String::new();
        for sent in 0..COMMANDS {
            burst.push_str(
                &encode_line(&command(
                    &format!("cut-{index}-{sent}"),
                    &format!("cut-key-{index}-{sent}"),
                    CommandPayload::Cut,
                ))
                .unwrap(),
            );
        }
        client.writer.write_all(burst.as_bytes()).unwrap();
    }
    let mut acknowledged = Vec::new();
    for (index, client) in clients.iter_mut().enumerate() {
        let mut previous = 0;
        for sent in 0..COMMANDS {
            match client.next_result() {
                CommandResult::Accepted { id, revision, .. } => {
                    assert_eq!(id, format!("cut-{index}-{sent}"));
                    assert!(revision > previous, "{revision} after {previous}");
                    previous = revision;
                    acknowledged.push(revision);
                }
                rejected @ CommandResult::Rejected { .. } => panic!("{rejected:?}"),
            }
        }
    }
    let elapsed = started.elapsed();
    acknowledged.sort_unstable();
    assert_eq!(acknowledged, (1..=TOTAL as u64).collect::<Vec<_>>());

    // Every acknowledgement is in hand. Kill the process outright.
    let mut child = daemon.child.take().unwrap();
    assert!(terminate_child(&mut child));
    let stderr = child_stderr(&mut child);
    let appends: Vec<usize> = stderr
        .lines()
        .filter(|line| line.starts_with("FREEMIXD_JOURNAL\tv=1\tappend=end\t"))
        .map(|line| {
            line.split('\t')
                .find_map(|field| field.strip_prefix("batches="))
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect();
    assert_eq!(appends.iter().sum::<usize>(), TOTAL, "{stderr}");
    eprintln!(
        "group commit: {TOTAL} commands from {CLIENTS} clients took {} journal appends, \
         largest group {}, all acknowledged in {elapsed:?}",
        appends.len(),
        appends.iter().max().unwrap()
    );
    assert!(
        appends.len() <= TOTAL / 2,
        "commands ready together must share appends: {appends:?}"
    );
    drop(clients);

    let crashed = store.scan_journal().unwrap();
    assert_eq!(crashed.batches().len(), TOTAL);
    assert_eq!(crashed.checkpoint_sequence(), 0);
    let daemon = Daemon::start(&project_path);
    let mut restarted = daemon.connect();
    assert_eq!(restarted.handshake(None).current_revision, TOTAL as u64);
    restarted.receive_snapshot();
    drop(restarted);
    daemon.wait_success();
    let persisted = store.load().unwrap();
    assert_eq!(persisted.position().revision, TOTAL as u64);
    assert_eq!(persisted.idempotency_receipts().len(), TOTAL);
}

/// Checkpoints must bound journal growth on their own, and recovery must land
/// on the exact state the daemon held, not merely a plausible one.
///
/// A run of `CHECKPOINTED_COMMANDS` commands is executed twice against
/// identical projects: once stopped cleanly, once killed and recovered. The two
/// projects must end byte-for-byte identical as `StoredProject` values —
/// revision, event sequence, frames rendered, runtime generation, clock time,
/// routing and every receipt.
#[test]
fn checkpoints_compact_the_journal_and_recovery_reproduces_the_exact_state() {
    /// One more than the daemon's checkpoint interval, so a checkpoint is
    /// forced mid-run without a clean shutdown.
    const CHECKPOINTED_COMMANDS: u32 = 65;

    fn cut_repeatedly(daemon: &Daemon, count: u32) {
        let mut client = daemon.connect();
        client.handshake(None);
        client.receive_snapshot();
        for revision in 1..=count {
            client.send(&command(
                &format!("cut-{revision}"),
                &format!("cut-key-{revision}"),
                CommandPayload::Cut,
            ));
            match client.next_result() {
                CommandResult::Accepted { revision: got, .. } => {
                    assert_eq!(got, u64::from(revision));
                }
                CommandResult::Rejected { code, message, .. } => {
                    panic!("command {revision} was rejected as {code}: {message}")
                }
            }
        }
    }

    let directory = TestDirectory::new("checkpoint-clean");
    let clean_path = directory.project_path();
    create_project(&clean_path);
    let clean_store = ProjectStore::new(&clean_path).unwrap();
    let daemon = Daemon::start(&clean_path);
    cut_repeatedly(&daemon, CHECKPOINTED_COMMANDS);
    daemon.wait_success();
    let clean = clean_store.load().unwrap();
    assert_eq!(clean.position().revision, u64::from(CHECKPOINTED_COMMANDS));

    let crash_directory = TestDirectory::new("checkpoint-crash");
    let crash_path = crash_directory.project_path();
    create_project(&crash_path);
    let crash_store = ProjectStore::new(&crash_path).unwrap();
    let daemon = Daemon::start(&crash_path);
    cut_repeatedly(&daemon, CHECKPOINTED_COMMANDS);
    daemon.stop();

    // The bounded checkpoint fired mid-run: the manifest advanced without a
    // clean shutdown, and only the commands after it were left to replay.
    let crashed = crash_store.load().unwrap();
    assert!(
        crashed.position().revision > 0 && crashed.position().revision < clean.position().revision,
        "a checkpoint must have advanced the manifest mid-run, found revision {}",
        crashed.position().revision
    );
    let scan = crash_store.scan_journal().unwrap();
    assert_eq!(scan.checkpoint_revision(), crashed.position().revision);
    assert_eq!(
        u64::from(CHECKPOINTED_COMMANDS) - crashed.position().revision,
        scan.batches().len() as u64,
        "every command after the checkpoint must still be in the journal"
    );

    let daemon = Daemon::start(&crash_path);
    let mut client = daemon.connect();
    assert_eq!(
        client.handshake(None).current_revision,
        u64::from(CHECKPOINTED_COMMANDS)
    );
    drop(client);
    daemon.wait_success();

    assert_eq!(crash_store.load().unwrap(), clean);
    // Checkpointing discarded what it applied instead of retaining it forever.
    let settled = crash_store.scan_journal().unwrap();
    assert_eq!(settled.batches(), []);
    assert_eq!(
        settled.checkpoint_revision(),
        u64::from(CHECKPOINTED_COMMANDS)
    );
}

#[test]
fn live_stinger_slot_mutations_fire_immediately_and_survive_restart() {
    let directory = TestDirectory::new("live-stinger-configuration");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    assert_eq!(
        client
            .handshake_version(CURRENT_PROTOCOL_VERSION, None)
            .protocol,
        CURRENT_PROTOCOL_VERSION
    );
    client.receive_snapshot();

    configure_and_fire_stinger(&mut client);
    replace_live_stinger(&mut client);
    drop(client);
    daemon.wait_success();

    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.position().revision, 3);
    assert_eq!(persisted.idempotency_receipts().len(), 3);
    assert_eq!(
        (
            persisted.runtime_routing().desired_program_id,
            persisted.runtime_routing().realized_program_id,
            persisted.runtime_routing().desired_preview_id,
            persisted.runtime_routing().realized_preview_id,
        ),
        (
            Some(domain_input(2)),
            Some(domain_input(2)),
            Some(domain_input(1)),
            Some(domain_input(1)),
        )
    );
    let replacement = persisted.project().stingers()[0];
    assert_eq!(replacement.slot.number(), 8);
    assert_eq!(replacement.media_input, domain_input(2));
    assert!(!replacement.preload);
    assert_eq!(replacement.cut_point_frames, 7);
    assert_eq!(
        replacement.audio_policy,
        fm_model::StingerAudioPolicy::Muted
    );
    assert_eq!(
        replacement.missing_media_fallback,
        fm_model::StingerMissingMediaFallback::KeepProgram
    );

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    assert_eq!(
        client
            .handshake_version(CURRENT_PROTOCOL_VERSION, None)
            .current_revision,
        3
    );
    let snapshot = client.receive_snapshot();
    let restarted = &snapshot.stingers[0];
    assert_eq!(restarted.slot.number(), 8);
    assert_eq!(restarted.media_input, input(2));
    assert!(!restarted.preload);
    assert_eq!(restarted.cut_point_frames, 7);
    assert_eq!(restarted.audio_policy, StingerAudioPolicy::Muted);
    assert_eq!(
        restarted.missing_media_fallback,
        StingerMissingMediaFallback::KeepProgram
    );
    assert_eq!(
        restarted.readiness,
        fm_protocol::StingerReadiness::NotRequested
    );

    remove_live_stinger(&mut client);
    drop(client);
    daemon.wait_success();

    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.position().revision, 4);
    assert_eq!(persisted.idempotency_receipts().len(), 4);
    assert_eq!(persisted.project().stingers(), []);

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    assert_eq!(
        client
            .handshake_version(CURRENT_PROTOCOL_VERSION, None)
            .current_revision,
        4
    );
    let snapshot = client.receive_snapshot();
    assert_eq!(snapshot.stingers, []);
    drop(client);
    daemon.wait_success();
}

fn configure_and_fire_stinger(client: &mut Client) {
    client.send(&command_version(
        CURRENT_PROTOCOL_VERSION,
        "configure-stinger",
        "configure-stinger-key",
        CommandPayload::ConfigureStinger {
            slot: WireStingerSlotId::new(8).unwrap(),
            media_input: input(3),
            preload: true,
            cut_point_frames: 1,
            audio_policy: StingerAudioPolicy::MixWithProgram,
            missing_media_fallback: StingerMissingMediaFallback::Cut,
        },
    ));
    assert!(matches!(
        client.receive(),
        WireMessage::CommandResult(CommandResult::Accepted { revision: 1, .. })
    ));
    assert!(matches!(
        client.receive(),
        WireMessage::Event(fm_protocol::EventMessage {
            payload: fm_protocol::EventPayload::StingerSlotsChanged { .. },
            ..
        })
    ));
    assert!(matches!(
        client.receive(),
        WireMessage::RuntimeEvent(fm_protocol::RuntimeEventMessage { revision: 1, .. })
    ));
    client.send(&command_version(
        CURRENT_PROTOCOL_VERSION,
        "fire-stinger",
        "fire-stinger-key",
        CommandPayload::Stinger {
            slot: WireStingerSlotId::new(8).unwrap(),
            duration_frames: 2,
        },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 2, .. }
    ));
    // The frame loop plays the stinger's second frame after the answer; a
    // slot is reconfigured only once it has ended.
    await_switcher_realized(client, 2);
}

/// Reads until the switcher realization of `revision`: a timed transition
/// completing on the frame loop after its command was answered.
fn await_switcher_realized(client: &mut Client, revision: u64) {
    loop {
        if let WireMessage::RuntimeEvent(runtime) = client.receive()
            && runtime.revision == revision
            && matches!(
                &runtime.event,
                RuntimeLifecycleEvent::Realized { domain, .. } if domain == "switcher"
            )
        {
            return;
        }
    }
}

fn replace_live_stinger(client: &mut Client) {
    client.send(&command_version(
        CURRENT_PROTOCOL_VERSION,
        "replace-stinger",
        "replace-stinger-key",
        CommandPayload::ConfigureStinger {
            slot: WireStingerSlotId::new(8).unwrap(),
            media_input: input(2),
            preload: false,
            cut_point_frames: 7,
            audio_policy: StingerAudioPolicy::Muted,
            missing_media_fallback: StingerMissingMediaFallback::KeepProgram,
        },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 3, .. }
    ));
}

fn remove_live_stinger(client: &mut Client) {
    client.send(&command_version(
        CURRENT_PROTOCOL_VERSION,
        "remove-stinger",
        "remove-stinger-key",
        CommandPayload::RemoveStinger {
            slot: WireStingerSlotId::new(8).unwrap(),
        },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 4, .. }
    ));
}

#[test]
fn slide_command_settles_and_survives_daemon_restart() {
    let directory = TestDirectory::new("slide-restart");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    let initial = client.handshake_version(CURRENT_PROTOCOL_VERSION, None);
    assert_eq!(initial.protocol, CURRENT_PROTOCOL_VERSION);
    client.receive_snapshot();

    client.send(&command_version(
        CURRENT_PROTOCOL_VERSION,
        "slide-command",
        "slide-key",
        CommandPayload::Slide { duration_frames: 3 },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 1, .. }
    ));
    drop(client);
    daemon.wait_success();

    let store = ProjectStore::new(&project_path).unwrap();
    let persisted = store.load().unwrap();
    assert_eq!(persisted.position().revision, 1);
    assert_eq!(persisted.position().event_sequence, 1);
    assert_eq!(persisted.position().runtime_generation, 1);
    assert_eq!(persisted.position().frames_rendered, 3);
    assert_eq!(
        persisted.runtime_routing().realized_program_id,
        Some(domain_input(2))
    );
    assert_eq!(
        persisted.runtime_routing().realized_preview_id,
        Some(domain_input(1))
    );

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    let resumed = client.handshake_version(
        CURRENT_PROTOCOL_VERSION,
        Some(EventCursor {
            engine: initial.engine,
            revision: 1,
        }),
    );
    assert!(resumed.resume);
    assert_eq!(resumed.current_revision, 1);
    drop(client);
    daemon.wait_success();
    assert_eq!(store.load().unwrap(), persisted);
}

#[test]
fn zoom_command_settles_and_survives_daemon_restart() {
    let directory = TestDirectory::new("zoom-restart");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    let initial = client.handshake_version(CURRENT_PROTOCOL_VERSION, None);
    assert_eq!(initial.protocol, CURRENT_PROTOCOL_VERSION);
    client.receive_snapshot();

    client.send(&command_version(
        CURRENT_PROTOCOL_VERSION,
        "zoom-command",
        "zoom-key",
        CommandPayload::Zoom { duration_frames: 3 },
    ));
    assert!(matches!(
        client.next_result(),
        CommandResult::Accepted { revision: 1, .. }
    ));
    drop(client);
    daemon.wait_success();

    let store = ProjectStore::new(&project_path).unwrap();
    let persisted = store.load().unwrap();
    assert_eq!(persisted.position().revision, 1);
    assert_eq!(persisted.position().event_sequence, 1);
    assert_eq!(persisted.position().runtime_generation, 1);
    assert_eq!(persisted.position().frames_rendered, 3);
    assert_eq!(
        persisted.runtime_routing().realized_program_id,
        Some(domain_input(2))
    );
    assert_eq!(
        persisted.runtime_routing().realized_preview_id,
        Some(domain_input(1))
    );

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    let resumed = client.handshake_version(
        CURRENT_PROTOCOL_VERSION,
        Some(EventCursor {
            engine: initial.engine,
            revision: 1,
        }),
    );
    assert!(resumed.resume);
    assert_eq!(resumed.current_revision, 1);
    drop(client);
    daemon.wait_success();
    assert_eq!(store.load().unwrap(), persisted);
}

/// The simulated daemon realizes a timed transition on its frame loop, as
/// the native daemon does: the command is answered on its first frame,
/// another client's edit is accepted on a frame inside it and its Cut
/// refused as in flight, the switcher realization arrives once the
/// transition has played at the show's frame rate, and the journal
/// replays every command onto the frame it was committed at.
#[test]
#[allow(clippy::too_many_lines)]
fn simulated_daemon_realizes_a_timed_transition_on_its_frame_loop() {
    let directory = TestDirectory::new("simulated-frame-loop");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut operator = daemon.connect();
    let mut other = daemon.connect();
    for (client, role) in [(&mut operator, Role::Operator), (&mut other, Role::Admin)] {
        client
            .reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        client.handshake_as(role, None);
        client.receive_snapshot();
    }

    // 50 frames at 25 fps: two seconds of fade.
    let sent = Instant::now();
    operator.send(&command(
        "fade",
        "fade-key",
        CommandPayload::Fade {
            duration_frames: 50,
        },
    ));
    let answered = loop {
        match operator.receive() {
            WireMessage::CommandResult(result) => {
                assert!(
                    matches!(result, CommandResult::Accepted { revision: 1, .. }),
                    "{result:?}"
                );
                break sent.elapsed();
            }
            WireMessage::RuntimeEvent(runtime) => assert!(
                !matches!(runtime.event, RuntimeLifecycleEvent::Realized { .. }),
                "the fade was realized before it was answered: {runtime:?}"
            ),
            _ => {}
        }
    };
    assert!(
        answered < Duration::from_secs(1),
        "the fade was answered after {answered:?}, not on its first frame"
    );

    other.send(&command(
        "rename",
        "rename-key",
        CommandPayload::RenameInput {
            input: input(1),
            name: "Renamed mid fade".into(),
        },
    ));
    assert_eq!(accepted_revision(&mut other, "rename"), 2);
    other.send(&command("cut", "cut-key", CommandPayload::Cut));
    assert!(
        matches!(
            other.next_result(),
            CommandResult::Rejected { ref code, current_revision: 2, .. } if code == "conflict"
        ),
        "a Cut during the fade is refused as in flight"
    );
    let mid = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(mid.desired_program, input(2));
    assert_eq!(mid.realized_program, input(1), "the fade is still running");

    await_switcher_realized(&mut operator, 1);
    let realized = sent.elapsed();
    assert!(
        realized >= Duration::from_millis(1_800),
        "the fade's 50 frames were realized in {realized:?}"
    );
    let ended = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(ended.realized_program, input(2));
    other.send(&command("cut-after", "cut-after-key", CommandPayload::Cut));
    assert_eq!(accepted_revision(&mut other, "cut-after"), 3);
    await_switcher_realized(&mut other, 3);
    drop(operator);
    drop(other);
    // Killed: recovery replays every command onto the frame it was
    // committed at, landing on each acknowledged position.
    daemon.stop();
    let restarted = Daemon::start(&project_path);
    let snapshot = snapshot_of(&restarted, Role::Viewer);
    assert_eq!(snapshot.revision, 3);
    assert_eq!(snapshot.realized_program, input(1));
    restarted.wait_success();
    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.position().revision, 3);
    assert_eq!(persisted.position().frames_rendered, 51);
    assert_eq!(
        persisted.runtime_routing().realized_program_id,
        Some(domain_input(1))
    );
    assert_eq!(persisted.project().inputs()[0].name, "Renamed mid fade");
}

/// A title taken off air with an Out phase is answered on the phase's first
/// frame and realized once the phase has played at the show's frame rate,
/// as on the native daemon; another client's edit inside the phase is
/// realized first, and the journal replays both onto their frames.
#[test]
#[allow(clippy::too_many_lines)]
fn simulated_daemon_realizes_a_title_off_air_when_its_out_phase_ends() {
    use fm_titles::fm_animation::{AnimationPreset, Phase, Timebase};

    let directory = TestDirectory::new("simulated-title-out");
    let project_path = directory.project_path();
    let mut template = process_title_template();
    // Keyed at the show's 25 fps: 50 frames are two seconds of fade.
    template.animation =
        fm_titles::TitleAnimation::empty(Timebase::new(FrameRate::new(25, 1).unwrap()));
    template
        .apply_animation_preset(
            fm_titles::ElementId::new(NonZeroU128::new(1).unwrap()),
            Phase::Out,
            AnimationPreset::Fade,
            50,
        )
        .unwrap();
    create_title_project_with(&project_path, template);
    let daemon = Daemon::start_without_once(&project_path);
    let mut operator = daemon.connect();
    let mut other = daemon.connect();
    for client in [&mut operator, &mut other] {
        client
            .reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        client.handshake_as(Role::Admin, None);
        client.receive_snapshot();
    }

    operator.send(&command(
        "take",
        "take-key",
        CommandPayload::TakeTitle {
            input: input(4),
            channel: fm_protocol::WireOverlayChannelId::new(2).unwrap(),
            base_revision: 3,
            fields: Vec::new(),
        },
    ));
    assert_eq!(accepted_revision(&mut operator, "take"), 1);
    await_switcher_realized(&mut operator, 1);
    // Let the channel's take transition settle into the Hold pose.
    std::thread::sleep(Duration::from_millis(500));

    let sent = Instant::now();
    operator.send(&command(
        "off",
        "off-key",
        CommandPayload::TitleOffAir { input: input(4) },
    ));
    let answered = loop {
        match operator.receive() {
            WireMessage::CommandResult(result) => {
                assert!(
                    matches!(result, CommandResult::Accepted { revision: 2, .. }),
                    "{result:?}"
                );
                break sent.elapsed();
            }
            WireMessage::RuntimeEvent(runtime) => assert!(
                runtime.revision != 2,
                "the off-air was realized before it was answered: {runtime:?}"
            ),
            _ => {}
        }
    };
    assert!(
        answered < Duration::from_secs(1),
        "the off-air was answered after {answered:?}, not on its first frame"
    );

    other.send(&command(
        "rename",
        "rename-key",
        CommandPayload::RenameInput {
            input: input(1),
            name: "Renamed mid Out phase".into(),
        },
    ));
    assert_eq!(accepted_revision(&mut other, "rename"), 3);
    let mut realized = Vec::new();
    while !realized.contains(&2) {
        if let WireMessage::RuntimeEvent(runtime) = operator.receive()
            && matches!(
                &runtime.event,
                RuntimeLifecycleEvent::Realized { domain, .. } if domain == "switcher" || domain == "project"
            )
        {
            realized.push(runtime.revision);
        }
    }
    let ended = sent.elapsed();
    assert_eq!(
        realized,
        [3, 2],
        "the edit inside the phase is realized first"
    );
    assert!(
        ended >= Duration::from_millis(1_800),
        "the off-air's 50-frame Out phase was realized in {ended:?}"
    );
    let snapshot = snapshot_of(&daemon, Role::Viewer);
    assert!(
        snapshot
            .realized_overlays
            .iter()
            .all(|overlay| !overlay.active),
        "{:?}",
        snapshot.realized_overlays
    );
    drop(operator);
    drop(other);
    // Killed: recovery replays the off-air and the edit onto their frames.
    daemon.stop();
    let restarted = Daemon::start(&project_path);
    let snapshot = snapshot_of(&restarted, Role::Viewer);
    assert_eq!(snapshot.revision, 3);
    assert!(
        snapshot
            .realized_overlays
            .iter()
            .all(|overlay| !overlay.active)
    );
    restarted.wait_success();
    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.position().revision, 3);
    assert_eq!(
        persisted.project().inputs()[0].name,
        "Renamed mid Out phase"
    );
}
/// A Studio client subscribing while a fade runs holds its realized buses
/// until the fade itself completes (Protocol 2.98): its snapshot names the
/// fade in flight, and a title off-air committed before the snapshot whose
/// Out phase ends first is realized with a revision up to the snapshot's
/// without ending the hold.
#[test]
#[allow(clippy::too_many_lines)]
fn a_studio_subscribing_mid_fade_holds_until_the_fade_completes() {
    use fm_titles::fm_animation::{AnimationPreset, Phase, Timebase};

    let directory = TestDirectory::new("simulated-mid-fade-subscribe");
    let project_path = directory.project_path();
    let mut template = process_title_template();
    // Keyed at the show's 25 fps: a one-second Out phase.
    template.animation =
        fm_titles::TitleAnimation::empty(Timebase::new(FrameRate::new(25, 1).unwrap()));
    template
        .apply_animation_preset(
            fm_titles::ElementId::new(NonZeroU128::new(1).unwrap()),
            Phase::Out,
            AnimationPreset::Fade,
            25,
        )
        .unwrap();
    create_title_project_with(&project_path, template);
    let daemon = Daemon::start_without_once(&project_path);
    let mut operator = daemon.connect();
    operator
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    operator.handshake_as(Role::Admin, None);
    operator.receive_snapshot();

    operator.send(&command(
        "take",
        "take-key",
        CommandPayload::TakeTitle {
            input: input(4),
            channel: fm_protocol::WireOverlayChannelId::new(2).unwrap(),
            base_revision: 3,
            fields: Vec::new(),
        },
    ));
    assert_eq!(accepted_revision(&mut operator, "take"), 1);
    await_switcher_realized(&mut operator, 1);
    operator.send(&command(
        "preview",
        "preview-key",
        CommandPayload::SelectPreview { input: input(2) },
    ));
    assert_eq!(accepted_revision(&mut operator, "preview"), 2);
    await_switcher_realized(&mut operator, 2);
    // Let the channel's take transition settle into the Hold pose.
    std::thread::sleep(Duration::from_millis(500));

    // 100 frames at 25 fps: four seconds of fade, then the off-air inside.
    operator.send(&command(
        "fade",
        "fade-key",
        CommandPayload::Fade {
            duration_frames: 100,
        },
    ));
    assert_eq!(accepted_revision(&mut operator, "fade"), 3);
    operator.send(&command(
        "off",
        "off-key",
        CommandPayload::TitleOffAir { input: input(4) },
    ));
    assert_eq!(accepted_revision(&mut operator, "off"), 4);

    let mid = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(mid.revision, 4);
    assert_eq!(mid.transitions_in_flight, [3]);
    assert_eq!(mid.realized_program, input(1));
    assert_eq!(mid.desired_program, input(2));

    let mut studio_client = ProtocolClient::new(ClientConfig::new(
        "process-test",
        ClientType::Studio,
        Role::Viewer,
        "mid-fade-studio",
        project_id(),
    ))
    .unwrap();
    studio_client.start_connect().unwrap();
    let mut studio = connect_current_client(&daemon, &mut studio_client);
    studio
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let held = |client: &ProtocolClient| {
        let switcher = client.model().state().unwrap().switcher();
        assert!(switcher.bus_change_in_flight(), "{switcher:?}");
        assert_eq!(switcher.realized.program, domain_input(1));
        assert_eq!(switcher.desired.program, domain_input(2));
    };
    held(&studio_client);

    // The off-air's Out phase ends first: a revision up to the snapshot's,
    // realized while the fade still runs.
    let mut realized = Vec::new();
    while !realized.contains(&3) {
        let message = studio.receive();
        // Monitor frames, title phases, replay and reel status, the
        // once-a-second health, recorder, stream, source-sync, and audio
        // records are the TCP session's, not the protocol client's.
        if matches!(
            message,
            WireMessage::MonitorFrame(_)
                | WireMessage::TitlePhases(_)
                | WireMessage::ReplayStatus(_)
                | WireMessage::ReelStatus(_)
                | WireMessage::HealthStatus(_)
                | WireMessage::RecorderStatus(_)
                | WireMessage::StreamStatus(_)
                | WireMessage::SourceSyncStatus(_)
                | WireMessage::AudioMeters(_)
        ) {
            continue;
        }
        let switcher_revision = match &message {
            WireMessage::RuntimeEvent(runtime)
                if matches!(
                    &runtime.event,
                    RuntimeLifecycleEvent::Realized { domain, .. } if domain == "switcher"
                ) =>
            {
                Some(runtime.revision)
            }
            _ => None,
        };
        studio_client
            .intake(message.clone())
            .unwrap_or_else(|error| panic!("{error:?}: {message:?}"));
        if let Some(revision) = switcher_revision {
            realized.push(revision);
            if revision != 3 {
                held(&studio_client);
            }
        }
    }
    assert_eq!(realized, [4, 3], "the Out phase ends inside the fade");
    let switcher = studio_client.model().state().unwrap().switcher();
    assert!(!switcher.bus_change_in_flight(), "{switcher:?}");
    assert_eq!(switcher.realized.program, domain_input(2));
    assert_eq!(
        snapshot_of(&daemon, Role::Viewer).transitions_in_flight,
        Vec::<u64>::new()
    );
    drop(studio);
    drop(operator);
    daemon.stop();
}

/// A title take with an In phase is answered on the phase's first frame
/// and realized once the phase has played at the show's frame rate, after
/// another client's edit inside it; an off-air inside a second take's In
/// phase supersedes that take, and the journal replays every command.
#[test]
#[allow(clippy::too_many_lines)]
fn simulated_daemon_realizes_a_title_take_when_its_in_phase_ends() {
    use fm_titles::fm_animation::{AnimationPreset, Phase, Timebase};

    let directory = TestDirectory::new("simulated-title-in");
    let project_path = directory.project_path();
    let mut template = process_title_template();
    // Keyed at the show's 25 fps: 50 frames are two seconds of fade.
    template.animation =
        fm_titles::TitleAnimation::empty(Timebase::new(FrameRate::new(25, 1).unwrap()));
    template
        .apply_animation_preset(
            fm_titles::ElementId::new(NonZeroU128::new(1).unwrap()),
            Phase::In,
            AnimationPreset::Fade,
            50,
        )
        .unwrap();
    create_title_project_with(&project_path, template);
    let daemon = Daemon::start_without_once(&project_path);
    let mut operator = daemon.connect();
    let mut other = daemon.connect();
    for client in [&mut operator, &mut other] {
        client
            .reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        client.handshake_as(Role::Admin, None);
        client.receive_snapshot();
    }
    let take = |id: &str| {
        command(
            id,
            &format!("{id}-key"),
            CommandPayload::TakeTitle {
                input: input(4),
                channel: fm_protocol::WireOverlayChannelId::new(2).unwrap(),
                base_revision: 3,
                fields: Vec::new(),
            },
        )
    };

    let sent = Instant::now();
    operator.send(&take("take"));
    let answered = loop {
        match operator.receive() {
            WireMessage::CommandResult(result) => {
                assert!(
                    matches!(result, CommandResult::Accepted { revision: 1, .. }),
                    "{result:?}"
                );
                break sent.elapsed();
            }
            WireMessage::RuntimeEvent(runtime) => assert!(
                runtime.revision != 1,
                "the take was realized before it was answered: {runtime:?}"
            ),
            _ => {}
        }
    };
    assert!(
        answered < Duration::from_secs(1),
        "the take was answered after {answered:?}, not on its first frame"
    );
    other.send(&command(
        "rename",
        "rename-key",
        CommandPayload::RenameInput {
            input: input(1),
            name: "Renamed mid In phase".into(),
        },
    ));
    assert_eq!(accepted_revision(&mut other, "rename"), 2);
    let mut realized = Vec::new();
    while !realized.contains(&1) {
        if let WireMessage::RuntimeEvent(runtime) = operator.receive()
            && matches!(
                &runtime.event,
                RuntimeLifecycleEvent::Realized { domain, .. } if domain == "switcher" || domain == "project"
            )
        {
            realized.push(runtime.revision);
        }
    }
    let ended = sent.elapsed();
    assert_eq!(
        realized,
        [2, 1],
        "the edit inside the phase is realized first"
    );
    assert!(
        ended >= Duration::from_millis(1_800),
        "the take's 50-frame In phase was realized in {ended:?}"
    );

    // Off air (no Out phase), then a second take: an off-air inside its
    // In phase supersedes it.
    operator.send(&command(
        "off",
        "off-key",
        CommandPayload::TitleOffAir { input: input(4) },
    ));
    assert_eq!(accepted_revision(&mut operator, "off"), 3);
    await_switcher_realized(&mut operator, 3);
    operator.send(&take("retake"));
    assert_eq!(accepted_revision(&mut operator, "retake"), 4);
    operator.send(&command(
        "off-mid-in",
        "off-mid-in-key",
        CommandPayload::TitleOffAir { input: input(4) },
    ));
    assert_eq!(accepted_revision(&mut operator, "off-mid-in"), 5);
    let superseded = loop {
        if let WireMessage::RuntimeEvent(runtime) = operator.receive()
            && runtime.revision == 4
        {
            break runtime.event;
        }
    };
    assert_eq!(
        superseded,
        RuntimeLifecycleEvent::Superseded { by_revision: 5 }
    );
    await_switcher_realized(&mut operator, 5);
    drop(operator);
    drop(other);
    // Killed: recovery replays every command onto its frame.
    daemon.stop();
    let restarted = Daemon::start(&project_path);
    let snapshot = snapshot_of(&restarted, Role::Viewer);
    assert_eq!(snapshot.revision, 5);
    assert!(
        snapshot
            .realized_overlays
            .iter()
            .all(|overlay| !overlay.active)
    );
    restarted.wait_success();
    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.position().revision, 5);
    assert_eq!(persisted.project().inputs()[0].name, "Renamed mid In phase");
}

/// An overlay take with a timed transition is answered on its first frame
/// and realized once the transition has played at the show's frame rate;
/// a Cut meanwhile is accepted and realized first, and the journal replays
/// both.
#[test]
fn simulated_daemon_realizes_an_overlay_take_when_its_transition_ends() {
    let directory = TestDirectory::new("simulated-overlay-motion");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut operator = daemon.connect();
    operator
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    operator.handshake_as(Role::Admin, None);
    operator.receive_snapshot();
    let channel = fm_protocol::WireOverlayChannelId::new(1).unwrap();
    // 50 frames at 25 fps: two seconds of fade.
    operator.send(&command(
        "configure",
        "configure-key",
        CommandPayload::ConfigureOverlayTransition {
            channel,
            transition: fm_protocol::OverlayTransitionKind::Fade,
            duration_frames: 50,
        },
    ));
    assert_eq!(accepted_revision(&mut operator, "configure"), 1);
    await_switcher_realized(&mut operator, 1);

    let sent = Instant::now();
    operator.send(&command(
        "take",
        "take-key",
        CommandPayload::TakeOverlay {
            channel,
            source: input(2),
        },
    ));
    let answered = loop {
        match operator.receive() {
            WireMessage::CommandResult(result) => {
                assert!(
                    matches!(result, CommandResult::Accepted { revision: 2, .. }),
                    "{result:?}"
                );
                break sent.elapsed();
            }
            WireMessage::RuntimeEvent(runtime) => assert!(
                runtime.revision != 2,
                "the take was realized before it was answered: {runtime:?}"
            ),
            _ => {}
        }
    };
    assert!(
        answered < Duration::from_secs(1),
        "the take was answered after {answered:?}, not on its first frame"
    );
    // An overlay in transition never holds Program: a Cut is accepted.
    operator.send(&command("cut", "cut-key", CommandPayload::Cut));
    assert_eq!(accepted_revision(&mut operator, "cut"), 3);
    let mut realized = Vec::new();
    while !realized.contains(&2) {
        if let WireMessage::RuntimeEvent(runtime) = operator.receive()
            && matches!(
                &runtime.event,
                RuntimeLifecycleEvent::Realized { domain, .. } if domain == "switcher"
            )
        {
            realized.push(runtime.revision);
        }
    }
    let ended = sent.elapsed();
    assert_eq!(
        realized,
        [3, 2],
        "the Cut inside the fade is realized first"
    );
    assert!(
        ended >= Duration::from_millis(1_800),
        "the take's 50-frame fade was realized in {ended:?}"
    );
    let snapshot = snapshot_of(&daemon, Role::Viewer);
    assert!(snapshot.realized_overlays[0].active);
    assert_eq!(snapshot.realized_overlays[0].opacity, u8::MAX);
    drop(operator);
    // Killed: recovery replays the take and the Cut onto their frames.
    daemon.stop();
    let restarted = Daemon::start(&project_path);
    let snapshot = snapshot_of(&restarted, Role::Viewer);
    assert_eq!(snapshot.revision, 3);
    assert!(snapshot.realized_overlays[0].active);
    assert_eq!(snapshot.realized_program, input(2));
    restarted.wait_success();
}

#[test]
#[allow(clippy::too_many_lines)]
fn manual_alpha_fade_state_and_receipts_survive_restart_through_commit_and_cancel() {
    for (name, terminal, swaps_routes) in [
        (
            "manual-commit-restart",
            CommandPayload::CommitManualTransition,
            true,
        ),
        (
            "manual-cancel-restart",
            CommandPayload::CancelManualTransition,
            false,
        ),
    ] {
        let directory = TestDirectory::new(name);
        let project_path = directory.project_path();
        create_project(&project_path);

        let daemon = Daemon::start(&project_path);
        let mut client = daemon.connect();
        let hello = client.handshake_version(CURRENT_PROTOCOL_VERSION, None);
        assert_eq!(hello.protocol, CURRENT_PROTOCOL_VERSION);
        client.receive_snapshot();

        client.send(&command_version(
            CURRENT_PROTOCOL_VERSION,
            "manual-start",
            "manual-start-key",
            CommandPayload::StartManualTransition {
                kind: ManualTransitionKind::AlphaFade,
            },
        ));
        assert!(matches!(
            client.next_result(),
            CommandResult::Accepted { revision: 1, .. }
        ));
        client.send(&command_version(
            CURRENT_PROTOCOL_VERSION,
            "manual-set",
            "manual-set-key",
            CommandPayload::SetManualTransitionPosition {
                position: ManualTransitionPosition::new(6_250).unwrap(),
            },
        ));
        assert!(matches!(
            client.next_result(),
            CommandResult::Accepted { revision: 2, .. }
        ));
        drop(client);
        daemon.wait_success();

        let store = ProjectStore::new(&project_path).unwrap();
        let checkpoint = store.load().unwrap();
        let manual = checkpoint.runtime_manual_transitions();
        let desired = manual
            .desired
            .expect("desired manual state must be durable");
        let realized = manual
            .realized
            .expect("realized manual state must be durable");
        assert_eq!(desired.kind, PersistedManualTransitionKind::AlphaFade);
        assert_eq!(desired.interval_start_basis_points, 0);
        assert_eq!(desired.position_basis_points, 6_250);
        assert_eq!(realized.interval_start_basis_points, 6_250);
        assert_eq!(realized.position_basis_points, 6_250);
        assert_eq!(checkpoint.idempotency_receipts().len(), 2);

        let daemon = Daemon::start(&project_path);
        let mut client = daemon.connect();
        let hello = client.handshake_version(CURRENT_PROTOCOL_VERSION, None);
        assert_eq!(hello.current_revision, 2);
        let snapshot = client.receive_snapshot();
        assert!(matches!(
            snapshot.desired_manual_transition,
            ManualTransitionStatus::Active(state)
                if state.kind == ManualTransitionKind::AlphaFade
                    && state.interval_start == ManualTransitionPosition::START
                    && state.position.basis_points() == 6_250
        ));
        assert!(matches!(
            snapshot.realized_manual_transition,
            ManualTransitionStatus::Active(state)
                if state.interval_start.basis_points() == 6_250
                    && state.position.basis_points() == 6_250
        ));

        client.send(&command_version(
            CURRENT_PROTOCOL_VERSION,
            "manual-replay-different-command",
            "manual-set-key",
            CommandPayload::CancelManualTransition,
        ));
        assert!(matches!(
            client.next_result(),
            CommandResult::Accepted {
                id,
                revision: 2,
                ..
            } if id == "manual-set"
        ));
        client.send(&command_version(
            CURRENT_PROTOCOL_VERSION,
            "manual-terminal",
            "manual-terminal-key",
            terminal,
        ));
        assert!(matches!(
            client.next_result(),
            CommandResult::Accepted { revision: 3, .. }
        ));
        drop(client);
        daemon.wait_success();

        let final_state = store.load().unwrap();
        assert_eq!(final_state.runtime_manual_transitions().desired, None);
        assert_eq!(final_state.runtime_manual_transitions().realized, None);
        assert_eq!(final_state.idempotency_receipts().len(), 3);
        let routing = final_state.runtime_routing();
        let expected_program = if swaps_routes {
            domain_input(2)
        } else {
            domain_input(1)
        };
        let expected_preview = if swaps_routes {
            domain_input(1)
        } else {
            domain_input(2)
        };
        assert_eq!(routing.desired_program_id, Some(expected_program));
        assert_eq!(routing.realized_program_id, Some(expected_program));
        assert_eq!(routing.desired_preview_id, Some(expected_preview));
        assert_eq!(routing.realized_preview_id, Some(expected_preview));
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn manual_slide_state_survives_restart_through_commit_and_cancel() {
    for (name, terminal, swaps_routes) in [
        (
            "manual-slide-commit-restart",
            CommandPayload::CommitManualTransition,
            true,
        ),
        (
            "manual-slide-cancel-restart",
            CommandPayload::CancelManualTransition,
            false,
        ),
    ] {
        let directory = TestDirectory::new(name);
        let project_path = directory.project_path();
        create_project(&project_path);

        let daemon = Daemon::start(&project_path);
        let mut client = daemon.connect();
        client.handshake_version(CURRENT_PROTOCOL_VERSION, None);
        client.receive_snapshot();
        for (id, key, payload, revision) in [
            (
                "manual-slide-start",
                "manual-slide-start-key",
                CommandPayload::StartManualTransition {
                    kind: ManualTransitionKind::Slide,
                },
                1,
            ),
            (
                "manual-slide-position",
                "manual-slide-position-key",
                CommandPayload::SetManualTransitionPosition {
                    position: ManualTransitionPosition::new(6_250).unwrap(),
                },
                2,
            ),
        ] {
            client.send(&command_version(CURRENT_PROTOCOL_VERSION, id, key, payload));
            assert!(matches!(
                client.next_result(),
                CommandResult::Accepted {
                    revision: accepted,
                    ..
                } if accepted == revision
            ));
        }
        drop(client);
        daemon.wait_success();

        let store = ProjectStore::new(&project_path).unwrap();
        let checkpoint = store.load().unwrap();
        let manual = checkpoint.runtime_manual_transitions();
        assert!(matches!(
            (manual.desired, manual.realized),
            (Some(desired), Some(realized))
                if desired.kind == PersistedManualTransitionKind::Slide
                    && desired.interval_start_basis_points == 0
                    && desired.position_basis_points == 6_250
                    && realized.kind == PersistedManualTransitionKind::Slide
                    && realized.interval_start_basis_points == 6_250
                    && realized.position_basis_points == 6_250
        ));

        let daemon = Daemon::start(&project_path);
        let mut client = daemon.connect();
        let hello = client.handshake_version(CURRENT_PROTOCOL_VERSION, None);
        assert_eq!(hello.current_revision, 2);
        let snapshot = client.receive_snapshot();
        assert!(matches!(
            (
                snapshot.desired_manual_transition,
                snapshot.realized_manual_transition,
            ),
            (
                ManualTransitionStatus::Active(desired),
                ManualTransitionStatus::Active(realized),
            ) if desired.kind == ManualTransitionKind::Slide
                && desired.interval_start == ManualTransitionPosition::START
                && desired.position.basis_points() == 6_250
                && realized.kind == ManualTransitionKind::Slide
                && realized.interval_start.basis_points() == 6_250
                && realized.position.basis_points() == 6_250
        ));
        client.send(&command_version(
            CURRENT_PROTOCOL_VERSION,
            "manual-slide-terminal",
            "manual-slide-terminal-key",
            terminal,
        ));
        assert!(matches!(
            client.next_result(),
            CommandResult::Accepted { revision: 3, .. }
        ));
        drop(client);
        daemon.wait_success();

        let final_state = store.load().unwrap();
        assert_eq!(
            final_state.runtime_manual_transitions(),
            fm_persistence::RuntimeManualTransitions::default()
        );
        let routing = final_state.runtime_routing();
        let expected = if swaps_routes {
            (domain_input(2), domain_input(1))
        } else {
            (domain_input(1), domain_input(2))
        };
        assert_eq!(routing.desired_program_id, Some(expected.0));
        assert_eq!(routing.realized_program_id, Some(expected.0));
        assert_eq!(routing.desired_preview_id, Some(expected.1));
        assert_eq!(routing.realized_preview_id, Some(expected.1));
    }
}

#[test]
fn non_current_handshake_returns_protocol_mismatch() {
    let directory = TestDirectory::new("protocol-mismatch");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    client.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: ProtocolVersion::new(99, 0),
        build: "future".into(),
        client_type: ClientType::Integration,
        desired_role: Role::Operator,
        resume_cursor: None,
    }));
    assert!(matches!(
        client.receive(),
        WireMessage::HandshakeResponse(response)
            if matches!(&response.outcome, HandshakeOutcome::Rejected { error } if error.code == "protocol_mismatch")
    ));
    drop(client);
    daemon.wait_success();
}

/// RC-015: a raw Studio session of the simulated daemon receives a
/// `health_status` record once a statistics sample, with strictly increasing
/// sequences, its server identity, no GPU proxy, and (on Linux, from the
/// second sample) the process CPU utilization; an Integration peer gets none.
#[test]
fn simulated_studio_peer_receives_health_status_once_a_second() {
    let directory = TestDirectory::new("simulated-health-status");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut studio = daemon.connect();
    studio
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    studio.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Operator,
        resume_cursor: None,
    }));
    let WireMessage::HandshakeResponse(response) = studio.receive() else {
        panic!("expected handshake response");
    };
    let server = response.server.clone();
    studio.receive_snapshot();

    let mut statuses = Vec::new();
    while statuses.len() < 3 {
        statuses.push(receive_within(
            &mut studio,
            Duration::from_secs(5),
            "health_status",
            |message| match message {
                WireMessage::HealthStatus(status) => Some(status),
                _ => None,
            },
        ));
    }
    for pair in statuses.windows(2) {
        assert!(pair[0].sequence < pair[1].sequence);
        assert!(pair[0].health.uptime_ms < pair[1].health.uptime_ms);
    }
    for status in &statuses {
        assert_eq!(status.server, server);
        assert!(status.health.is_valid());
        assert_eq!(status.health.gpu_permille, None);
    }
    if cfg!(target_os = "linux") {
        assert!(statuses[2].health.cpu_permille.is_some());
    }

    let mut integration = daemon.connect();
    integration.handshake(None);
    integration.receive_snapshot();
    integration
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(2_500)))
        .unwrap();
    loop {
        let mut line = String::new();
        match integration.reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => assert!(
                !matches!(decode_line(&line).unwrap(), WireMessage::HealthStatus(_)),
                "integration peers must not receive health_status"
            ),
        }
    }
    drop(studio);
    drop(integration);
    daemon.stop();
}

/// RC-015 / Protocol 2.112: an Admin switches a rule off for the show;
/// the edit is announced, every new session's snapshot carries it, the
/// daemon stops evaluating the rule (silencing it is refused `not_found`),
/// an Operator may not change rules, and the setting survives a restart.
#[test]
#[allow(clippy::too_many_lines)] // three sessions and a restart
fn admin_switches_an_alert_rule_off_for_the_show() {
    use fm_protocol::{
        AlertRuleSetting, EventPayload, HealthAlertAction, HealthAlertRequest, HealthAlertRule,
    };

    let directory = TestDirectory::new("simulated-alert-rule-settings");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let off = AlertRuleSetting {
        enabled: false,
        ..AlertRuleSetting::default_for(HealthAlertRule::DiskLow)
    };

    // An Operator may not change the show's rules.
    let mut operator = daemon.connect();
    operator.handshake_as(Role::Operator, None);
    operator.receive_snapshot();
    operator.send(&command(
        "operator-rule",
        "operator-rule-key",
        CommandPayload::SetAlertRule(off),
    ));
    assert!(matches!(
        operator.next_result(),
        CommandResult::Rejected { code, .. } if code == "permission_denied"
    ));
    drop(operator);

    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Admin,
        resume_cursor: None,
    }));
    let WireMessage::HandshakeResponse(_) = admin.receive() else {
        panic!("expected handshake response");
    };
    assert!(admin.receive_snapshot().alert_rules.is_empty());
    admin.send(&command(
        "rule-off",
        "rule-off-key",
        CommandPayload::SetAlertRule(off),
    ));
    let revision = accepted_revision(&mut admin, "rule-off");
    let announced = receive_within(
        &mut admin,
        Duration::from_secs(5),
        "alert_rules_changed",
        |message| match message {
            WireMessage::Event(event) if event.cursor.revision == revision => match event.payload {
                EventPayload::AlertRulesChanged(settings) => Some(settings),
                _ => None,
            },
            _ => None,
        },
    );
    assert_eq!(announced, [off]);
    assert_eq!(snapshot_of(&daemon, Role::Viewer).alert_rules, [off]);

    // From the next statistics sample the rule is not evaluated.
    receive_within(
        &mut admin,
        Duration::from_secs(5),
        "a health_status after the edit",
        |message| matches!(message, WireMessage::HealthStatus(_)).then_some(()),
    );
    admin.send(&WireMessage::HealthAlertRequest(HealthAlertRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "silence-off".into(),
        rule: HealthAlertRule::DiskLow,
        action: HealthAlertAction::Silence {
            duration_ms: 60_000,
        },
    }));
    let code = receive_within(
        &mut admin,
        Duration::from_secs(5),
        "the silence refusal",
        |message| match message {
            WireMessage::Error(error) if error.request_id.as_deref() == Some("silence-off") => {
                Some(error.error.code)
            }
            _ => None,
        },
    );
    assert_eq!(code, "not_found");
    drop(admin);
    daemon.stop();

    // The setting is durable.
    let daemon = Daemon::start_without_once(&project_path);
    assert_eq!(snapshot_of(&daemon, Role::Viewer).alert_rules, [off]);
}

/// RC-015 / Protocol 2.109: an operator's Studio session silences a rule
/// and ends the silence, each answered by a `health_status` echoing the
/// request with the silence state, while the sequence it sees keeps
/// increasing across answers and once-a-second records; acknowledging a
/// rule that is not firing is refused `conflict`, and a Viewer may not
/// silence anything.
#[test]
#[allow(clippy::too_many_lines)] // two sessions, each action in turn
fn studio_operator_silences_and_unsilences_a_health_alert_rule() {
    use fm_protocol::{HealthAlertAction, HealthAlertRequest, HealthAlertRule};

    let directory = TestDirectory::new("simulated-health-alert-actions");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut studio = daemon.connect();
    studio
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    studio.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Operator,
        resume_cursor: None,
    }));
    let WireMessage::HandshakeResponse(_) = studio.receive() else {
        panic!("expected handshake response");
    };
    studio.receive_snapshot();
    let request = |id: &str, action| {
        WireMessage::HealthAlertRequest(HealthAlertRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: id.into(),
            rule: HealthAlertRule::DiskLow,
            action,
        })
    };
    // Every health sequence the session sees, in order.
    let mut sequences = Vec::new();
    let answer = |client: &mut Client, id: &str, sequences: &mut Vec<u64>| {
        receive_within(
            client,
            Duration::from_secs(5),
            id,
            |message| match message {
                WireMessage::HealthStatus(status) => {
                    sequences.push(status.sequence);
                    (status.request_id.as_deref() == Some(id)).then_some(Ok(status))
                }
                WireMessage::Error(error) if error.request_id.as_deref() == Some(id) => {
                    Some(Err(error.error.code))
                }
                _ => None,
            },
        )
    };
    // One once-a-second record first, so the answer must follow it.
    receive_within(
        &mut studio,
        Duration::from_secs(5),
        "health_status",
        |message| matches!(message, WireMessage::HealthStatus(_)).then_some(()),
    );

    studio.send(&request(
        "silence-1",
        HealthAlertAction::Silence {
            duration_ms: 600_000,
        },
    ));
    let silenced = answer(&mut studio, "silence-1", &mut sequences).unwrap();
    assert!(silenced.health.is_valid());
    let silence = silenced.health.silence(HealthAlertRule::DiskLow).unwrap();
    assert!(silence.until_ms > silenced.health.uptime_ms);
    assert!(silence.until_ms <= silenced.health.uptime_ms + 600_000);
    assert_eq!(silenced.health.silences.len(), 1);

    // The simulated daemon fires nothing, so there is nothing to
    // acknowledge.
    studio.send(&request(
        "ack-1",
        HealthAlertAction::Acknowledge {
            duration_ms: 60_000,
        },
    ));
    assert_eq!(
        answer(&mut studio, "ack-1", &mut sequences).unwrap_err(),
        "conflict"
    );

    // Later records keep the silence until it is ended.
    let kept = receive_within(
        &mut studio,
        Duration::from_secs(5),
        "a later health_status",
        |message| match message {
            WireMessage::HealthStatus(status) if status.request_id.is_none() => Some(status),
            _ => None,
        },
    );
    sequences.push(kept.sequence);
    assert!(kept.health.silence(HealthAlertRule::DiskLow).is_some());
    studio.send(&request("unsilence-1", HealthAlertAction::Unsilence));
    let unsilenced = answer(&mut studio, "unsilence-1", &mut sequences).unwrap();
    assert!(unsilenced.health.silences.is_empty());
    assert!(
        sequences.windows(2).all(|pair| pair[0] < pair[1]),
        "{sequences:?}"
    );

    let mut viewer = daemon.connect();
    viewer.handshake_as(Role::Viewer, None);
    viewer.receive_snapshot();
    viewer.send(&request(
        "viewer-silence",
        HealthAlertAction::Silence { duration_ms: 1_000 },
    ));
    let refused = receive_within(
        &mut viewer,
        Duration::from_secs(5),
        "the viewer's refusal",
        |message| match message {
            WireMessage::Error(error) if error.request_id.as_deref() == Some("viewer-silence") => {
                Some(error.error.code)
            }
            _ => None,
        },
    );
    assert_eq!(refused, "permission_denied");
    drop(studio);
    drop(viewer);
    daemon.stop();
}

#[test]
fn frozen_still_export_returns_the_latched_picture_as_png() {
    let directory = TestDirectory::new("frozen-still");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Operator, None);
    client.receive_snapshot();

    let source = WireInputId::from_domain(domain_input(1));
    client.send(&command(
        "freeze",
        "freeze",
        CommandPayload::SetInputFreeze {
            input: source,
            frozen: true,
        },
    ));
    let accepted = client.receive();
    assert!(
        matches!(
            accepted,
            WireMessage::CommandResult(CommandResult::Accepted { .. })
        ),
        "expected the freeze to be accepted: {accepted:?}"
    );

    client.send(&WireMessage::FrozenStillRequest(FrozenStillRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "still-1".into(),
        input: source,
    }));
    let (width, height, asset_uri, path) = receive_within(
        &mut client,
        Duration::from_secs(10),
        "the still response",
        |message| match message {
            WireMessage::FrozenStillResponse(response) if response.request_id == "still-1" => {
                Some((
                    response.width,
                    response.height,
                    response.asset_uri,
                    response.path,
                ))
            }
            WireMessage::Error(error) => panic!("still refused: {error:?}"),
            _ => None,
        },
    );
    assert!(width > 0 && height > 0);
    assert!(asset_uri.starts_with("asset://"), "{asset_uri}");
    let png = fs::read(project_path.join(&path)).unwrap();
    assert!(png.starts_with(&fm_video::PNG_SIGNATURE), "not a PNG");
    let header_width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let header_height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert_eq!((header_width, header_height), (width, height));

    // A request for an input that is not frozen is refused by name.
    client.send(&WireMessage::FrozenStillRequest(FrozenStillRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "still-2".into(),
        input: WireInputId::from_domain(domain_input(2)),
    }));
    let refused = receive_within(
        &mut client,
        Duration::from_secs(5),
        "a still refusal",
        |message| match message {
            WireMessage::Error(error) if error.request_id.as_deref() == Some("still-2") => {
                Some(error.error.code)
            }
            _ => None,
        },
    );
    assert_eq!(refused, "still_unavailable");
    daemon.stop();
}

#[test]
fn viewer_diagnostics_query_is_read_only_and_correlated() {
    let directory = TestDirectory::new("viewer-diagnostics");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    let handshake = client.handshake_as(Role::Viewer, None);
    client.receive_snapshot();
    client.send(&WireMessage::DiagnosticsRequest(DiagnosticsRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "diagnostics-1".into(),
    }));
    let response = client.receive();
    let WireMessage::DiagnosticsResponse(DiagnosticsResponse {
        protocol,
        request_id,
        engine,
        current_revision,
        oldest_retained_revision,
        newest_retained_revision,
        subscriber_count,
        retained_events_limit,
        subscriber_limit,
        subscriber_queue_limit,
        source_sync,
        production_clocks: _,
        health,
    }) = response
    else {
        panic!("expected diagnostics response");
    };
    assert_eq!(protocol, CURRENT_PROTOCOL_VERSION);
    assert_eq!(request_id, "diagnostics-1");
    assert_eq!(engine, handshake.engine);
    assert_eq!(current_revision, handshake.current_revision);
    assert_eq!(oldest_retained_revision, None);
    assert_eq!(newest_retained_revision, None);
    assert_eq!(subscriber_count, 1);
    assert!(retained_events_limit > 0);
    assert!(subscriber_limit > 0);
    assert!(subscriber_queue_limit > 0);
    // A daemon without live sources reports no drift loop.
    assert_eq!(source_sync, []);
    // The simulated daemon's health (RC-015): no GPU proxy, nothing firing.
    assert!(health.is_valid());
    assert_eq!(health.gpu_permille, None);
    assert_eq!(health.alerts, []);
    drop(client);
    let persisted = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(persisted.position().revision, handshake.current_revision);
    assert_eq!(persisted.idempotency_receipts(), []);
    daemon.stop();
}

#[test]
fn ptz_preset_virtual_inputs_are_published_to_viewers() {
    let directory = TestDirectory::new("ptz-presets");
    let project_path = directory.project_path();
    create_project(&project_path);
    let stored = ProjectStore::new(&project_path).unwrap().load().unwrap();
    let mut project = stored.project().clone();
    let mut inputs = fm_ptz::PresetVirtualInputs::new();
    inputs
        .insert(fm_ptz::PresetVirtualInput {
            id: fm_ptz::PresetVirtualInputId::new(
                fm_ptz::CameraId::new("cam-a").unwrap(),
                fm_ptz::PresetId::new(3),
            ),
            name: "Wide".to_owned(),
            thumbnail: Some("asset://thumbs/wide.png".to_owned()),
            enabled: true,
        })
        .unwrap();
    inputs
        .insert(fm_ptz::PresetVirtualInput {
            id: fm_ptz::PresetVirtualInputId::new(
                fm_ptz::CameraId::new("cam-b").unwrap(),
                fm_ptz::PresetId::new(0),
            ),
            name: "Close".to_owned(),
            thumbnail: None,
            enabled: false,
        })
        .unwrap();
    project
        .set_ptz_presets_document(inputs.to_document())
        .unwrap();
    ProjectStore::new(&project_path)
        .unwrap()
        .save(&stored.with_project(project).unwrap())
        .unwrap();

    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Viewer, None);
    client.receive_snapshot();
    client.send(&WireMessage::PtzPresetsRequest(PtzPresetsRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "ptz-1".into(),
    }));
    let WireMessage::PtzPresetsResponse(PtzPresetsResponse {
        protocol,
        request_id,
        presets,
    }) = client.receive()
    else {
        panic!("expected a preset response");
    };
    assert_eq!(protocol, CURRENT_PROTOCOL_VERSION);
    assert_eq!(request_id, "ptz-1");
    assert_eq!(
        presets,
        vec![
            PtzPresetStatus {
                camera: "cam-a".to_owned(),
                preset: 3,
                name: "Wide".to_owned(),
                thumbnail: Some("asset://thumbs/wide.png".to_owned()),
                enabled: true,
            },
            PtzPresetStatus {
                camera: "cam-b".to_owned(),
                preset: 0,
                name: "Close".to_owned(),
                thumbnail: None,
                enabled: false,
            },
        ]
    );
    drop(client);
    daemon.stop();
}

#[test]
fn non_loopback_bind_is_rejected_before_listening() {
    let directory = TestDirectory::new("exposed-bind");
    let project_path = directory.project_path();
    create_project(&project_path);
    let output = ProcessCommand::new(env!("CARGO_BIN_EXE_freemixd"))
        .arg("serve")
        .arg(project_path)
        .arg("--listen")
        .arg("0.0.0.0:0")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("requires a loopback")
    );
}

#[cfg(unix)]
#[test]
fn sigterm_notifies_established_client_then_exits_cleanly() {
    let directory = TestDirectory::new("sigterm-notifies-client");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start_without_once(&project_path);
    let mut session = TcpSession::new(
        ProtocolClient::new(ClientConfig::new(
            "process-test",
            ClientType::Integration,
            Role::Operator,
            "process-client",
            project_id(),
        ))
        .unwrap(),
    );
    assert!(matches!(
        session
            .connect(daemon.address, Duration::from_secs(1))
            .unwrap(),
        SessionEvent::Connected { .. }
    ));
    let status = ProcessCommand::new("/bin/kill")
        .args(["-TERM", &daemon.child.as_ref().unwrap().id().to_string()])
        .status()
        .unwrap();
    assert!(status.success(), "SIGTERM command failed: {status}");
    let deadline = Instant::now() + Duration::from_secs(1);
    assert!(matches!(
        session
            .receive_cancellable(Duration::from_millis(25), || Instant::now() >= deadline)
            .unwrap(),
        SessionEvent::Disconnected {
            cause: DisconnectCause::ServerShutdown,
            backoff,
        } if backoff.attempt == 1
    ));
    daemon.wait_success();
}

#[cfg(unix)]
#[test]
#[allow(clippy::too_many_lines)]
fn websocket_control_is_authenticated_ordered_and_raw_compatible() {
    let directory = TestDirectory::new("websocket-control");
    let project_path = directory.project_path();
    create_project(&project_path);
    let configured_token = "configured-token-0123456789abcdef";
    let presented_token = "presented-token-0123456789abcdef";
    let (daemon, web_address) = Daemon::start_web(&project_path, configured_token);
    let timeout = Duration::from_secs(1);
    let request = |token: &str| {
        tungstenite::http::Request::builder()
            .uri(format!("ws://{web_address}/v1/control"))
            .header("Host", web_address.to_string())
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header(
                "Sec-WebSocket-Key",
                tungstenite::handshake::client::generate_key(),
            )
            .header("Authorization", format!("Bearer {token}"))
            .body(())
            .unwrap()
    };
    let configure = |stream: &TcpStream| {
        stream.set_read_timeout(Some(timeout)).unwrap();
        stream.set_write_timeout(Some(timeout)).unwrap();
    };

    let unauthorized_stream = TcpStream::connect_timeout(&web_address, timeout).unwrap();
    configure(&unauthorized_stream);
    let unauthorized_request = request(presented_token);
    match tungstenite::client::client(unauthorized_request, unauthorized_stream) {
        Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(response))) => {
            assert_eq!(
                response.status(),
                tungstenite::http::StatusCode::UNAUTHORIZED
            );
            let response = format!("{response:?}");
            assert!(!response.contains(configured_token));
            assert!(!response.contains(presented_token));
        }
        result => panic!("unauthorized WebSocket upgrade result: {result:?}"),
    }

    let websocket_stream = TcpStream::connect_timeout(&web_address, timeout).unwrap();
    configure(&websocket_stream);
    let websocket_request = request(configured_token);
    let (mut websocket, _) =
        tungstenite::client::client(websocket_request, websocket_stream).unwrap();
    let receive = |websocket: &mut tungstenite::WebSocket<TcpStream>| -> WireMessage {
        loop {
            let message = match websocket.read().unwrap() {
                tungstenite::Message::Text(text) => {
                    assert!(text.as_str().ends_with('\n'));
                    decode_line(text.as_str()).unwrap()
                }
                message => panic!("expected WebSocket text frame, got {message:?}"),
            };
            // Lossy status records arrive on their own cadence; they are not
            // the ordered handshake, command, and event stream this test
            // asserts.
            if matches!(
                message,
                WireMessage::AudioMeters(_)
                    | WireMessage::StreamStatus(_)
                    | WireMessage::RecorderStatus(_)
                    | WireMessage::SourceSyncStatus(_)
                    | WireMessage::HealthStatus(_)
                    | WireMessage::TitlePhases(_)
                    | WireMessage::ReplayStatus(_)
                    | WireMessage::ReelStatus(_)
                    | WireMessage::MonitorFrame(_)
                    | WireMessage::InputThumbnail(_)
            ) {
                continue;
            }
            return message;
        }
    };
    let send = |websocket: &mut tungstenite::WebSocket<TcpStream>, message: &WireMessage| {
        websocket
            .send(tungstenite::Message::text(encode_line(message).unwrap()))
            .unwrap();
    };
    send(
        &mut websocket,
        &WireMessage::HandshakeRequest(HandshakeRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            build: "process-test".into(),
            client_type: ClientType::Integration,
            desired_role: Role::Operator,
            resume_cursor: None,
        }),
    );
    assert!(matches!(
        receive(&mut websocket),
        WireMessage::HandshakeResponse(response)
            if response.protocol == CURRENT_PROTOCOL_VERSION
                && response.granted_role == Role::Operator
    ));
    let WireMessage::Snapshot(snapshot) = receive(&mut websocket) else {
        panic!("expected snapshot");
    };
    // Every project scene's layout follows (Protocol 2.35).
    for _ in &snapshot.layout_scenes {
        assert!(matches!(
            receive(&mut websocket),
            WireMessage::SceneLayoutState(_)
        ));
    }

    let mut raw_session = TcpSession::new(
        ProtocolClient::new(ClientConfig::new(
            "process-test",
            ClientType::Integration,
            Role::Operator,
            "raw-process-client",
            project_id(),
        ))
        .unwrap(),
    );
    assert!(matches!(
        raw_session.connect(daemon.address, timeout).unwrap(),
        SessionEvent::Connected { .. }
    ));
    assert_eq!(raw_session.client().state(), &ConnectionState::Ready);

    send(
        &mut websocket,
        &command_version(
            CURRENT_PROTOCOL_VERSION,
            "web-cut",
            "web-cut-key",
            CommandPayload::Cut,
        ),
    );
    assert!(matches!(
        receive(&mut websocket),
        WireMessage::CommandResult(CommandResult::Accepted { id, revision: 1, .. })
            if id == "web-cut"
    ));
    let WireMessage::Event(event) = receive(&mut websocket) else {
        panic!("expected durable switcher event");
    };
    assert_eq!(event.cursor.revision, 1);
    assert!(matches!(
        event.payload,
        EventPayload::DesiredSwitcher { program, preview, .. }
            if program == input(2) && preview == input(1)
    ));
    let WireMessage::RuntimeEvent(runtime) = receive(&mut websocket) else {
        panic!("expected switcher runtime event");
    };
    assert_eq!(runtime.revision, 1);
    assert_eq!(runtime.generation, 1);
    assert_eq!(runtime.sequence, 1);
    assert!(matches!(
        runtime.event,
        RuntimeLifecycleEvent::Realized { domain, .. } if domain == "switcher"
    ));

    let status = ProcessCommand::new("/bin/kill")
        .args(["-TERM", &daemon.child.as_ref().unwrap().id().to_string()])
        .status()
        .unwrap();
    assert!(status.success(), "SIGTERM command failed: {status}");
    assert!(matches!(
        receive(&mut websocket),
        WireMessage::Error(error) if error.error.code == "server_shutting_down"
    ));
    match websocket.read() {
        Ok(tungstenite::Message::Close(_))
        | Err(
            tungstenite::Error::ConnectionClosed
            | tungstenite::Error::Protocol(
                tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
            ),
        ) => {}
        Err(tungstenite::Error::Io(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
        }
        result => panic!("WebSocket did not terminate cleanly: {result:?}"),
    }
    let deadline = Instant::now() + timeout;
    loop {
        match raw_session
            .receive_cancellable(Duration::from_millis(25), || Instant::now() >= deadline)
            .unwrap()
        {
            SessionEvent::Disconnected {
                cause: DisconnectCause::ServerShutdown,
                ..
            } => break,
            SessionEvent::Disconnected { cause, .. } => {
                panic!("raw client disconnected unexpectedly: {cause:?}")
            }
            _ => assert!(Instant::now() < deadline, "raw client shutdown timed out"),
        }
    }
    drop(websocket);
    drop(raw_session);
    daemon.wait_success();

    let stored = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(stored.position().revision, 1);
    assert!(stored.idempotency_receipts().iter().any(|receipt| {
        receipt.key() == "web-cut-key"
            && receipt.command_id() == "web-cut"
            && matches!(
                receipt.outcome(),
                fm_persistence::ReceiptOutcome::Accepted { revision: 1, .. }
            )
    }));
}

#[test]
fn help_documents_program_output_and_fullscreen_selection() {
    let output = ProcessCommand::new(env!("CARGO_BIN_EXE_freemixd"))
        .arg("help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("--fullscreen-program"));
    assert!(stdout.contains("--fullscreen-display 0"));
    assert!(stdout.contains("--display-output <spec>"));
    assert!(stdout.contains("--display-presenter"));
    assert!(
        stdout
            .contains("source=program|preview|output:<output-id>|multiview:<1|2>|confidence:<1|2>")
    );
    assert!(stdout.contains("scaling=fit|fill|stretch|1:1"));
    assert!(stdout.contains("--record-program output.mp4"));
    assert!(stdout.contains("--camera-helper PATH"));
    assert!(stdout.contains("never requests permission"));
    assert!(stdout.contains("--record-program=<path>"));
    assert!(stdout.contains("segments are created exclusively, never overwritten"));
    assert!(stdout.contains("later record-start segments use"));
    assert!(stdout.contains("configured startup support"));
    assert!(stdout.contains("FREEMIXD_RECORDER reports runtime health"));
    assert!(stdout.contains("zero-based index"));
}

#[test]
fn recording_without_native_media_fails_before_readiness() {
    let directory = TestDirectory::new("recording-requires-native");
    let project_path = directory.project_path();
    create_project(&project_path);
    let output = ProcessCommand::new(env!("CARGO_BIN_EXE_freemixd"))
        .arg("serve")
        .arg(project_path)
        .args(["--record-program", "capture.mp4"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        !String::from_utf8(output.stdout)
            .unwrap()
            .contains("FREEMIXD_READY")
    );
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("--record-program requires --native-media")
    );
}

fn create_project(path: &Path) {
    let project = StoredProject::from_project(
        canonical_project(),
        RuntimeRouting {
            desired_program_id: Some(domain_input(1)),
            realized_program_id: Some(domain_input(1)),
            desired_preview_id: Some(domain_input(2)),
            realized_preview_id: Some(domain_input(2)),
        },
        ProjectPosition {
            revision: 0,
            state_epoch: 1,
            event_sequence: 0,
            frames_rendered: 0,
            runtime_generation: 0,
            clock_time_nanos: 0,
        },
        Vec::new(),
    )
    .unwrap();
    ProjectStore::new(path).unwrap().save(&project).unwrap();
}

fn create_rename_project(path: &Path) {
    let frame_rate = FrameRate::new(25, 1).unwrap();
    let mut project = Project::new(
        project_id(),
        "Rename Test",
        ProjectSettings {
            frame_rate,
            video: VideoFormat {
                dimensions: VideoDimensions::new(16, 16).unwrap(),
                frame_rate,
                pixel_format: PixelFormat::Rgba8,
                scan: ScanMode::Progressive,
                color: ColorMetadata::default(),
            },
            audio: AudioFormat {
                sample_rate: SampleRate::new(44_100).unwrap(),
                sample_format: SampleFormat::I24,
                channels: ChannelLayout::stereo(),
            },
        },
    );
    for number in 1..=2 {
        project.add_input(Input {
            id: domain_input(number),
            name: format!("Input {number}"),
            kind: InputKind::Simulated(SimulatedInput::new(
                SimulatedVideo::Bars,
                SimulatedAudio::Silence,
            )),
            required_capabilities: Vec::new(),
        });
    }
    assert!(project.set_input_audio_strip(
        domain_input(1),
        InputAudioStripState {
            gain: InputGainMilliDb::new(-1_000).unwrap(),
            ..InputAudioStripState::default()
        }
    ));
    assert!(project.set_input_audio_strip(
        domain_input(2),
        InputAudioStripState {
            gain: InputGainMilliDb::new(-2_000).unwrap(),
            ..InputAudioStripState::default()
        }
    ));
    project.set_main_mix(MainMix::new(domain_input(1), domain_input(2)));
    let stored = StoredProject::from_project(
        project,
        RuntimeRouting {
            desired_program_id: Some(domain_input(1)),
            realized_program_id: Some(domain_input(1)),
            desired_preview_id: Some(domain_input(2)),
            realized_preview_id: Some(domain_input(2)),
        },
        ProjectPosition {
            revision: 0,
            state_epoch: 1,
            event_sequence: 0,
            frames_rendered: 0,
            runtime_generation: 0,
            clock_time_nanos: 0,
        },
        Vec::new(),
    )
    .unwrap();
    ProjectStore::new(path).unwrap().save(&stored).unwrap();
}

#[allow(clippy::too_many_lines)] // one literal stream project
fn create_stream_project(path: &Path) {
    const STREAM_ID_BASE: u128 = U64_MAX_ID + 500;
    let frame_rate = FrameRate::new(25, 1).unwrap();
    let mut project = Project::new(
        project_id(),
        "Stream Reconcile",
        ProjectSettings {
            frame_rate,
            video: VideoFormat {
                dimensions: VideoDimensions::new(16, 16).unwrap(),
                frame_rate,
                pixel_format: PixelFormat::Rgba8,
                scan: ScanMode::Progressive,
                color: ColorMetadata::default(),
            },
            audio: AudioFormat {
                sample_rate: SampleRate::new(44_100).unwrap(),
                sample_format: SampleFormat::I24,
                channels: ChannelLayout::stereo(),
            },
        },
    );
    for number in 1..=2 {
        project.add_input(Input {
            id: domain_input(number),
            name: format!("Input {number}"),
            kind: InputKind::Simulated(SimulatedInput::new(
                SimulatedVideo::Bars,
                SimulatedAudio::Silence,
            )),
            required_capabilities: Vec::new(),
        });
    }
    project.set_main_mix(MainMix::new(domain_input(1), domain_input(2)));
    let scene = scene_id(1);
    project.add_scene(Scene {
        id: scene,
        name: "Program scene".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![Layer {
            id: fm_model::LayerId::new(1).unwrap(),
            name: "Source".into(),
            source: SourceRef::Input(domain_input(1)),
            enabled: true,
            geometry: LayerGeometry::new(0, 0, 16, 16, Rotation::Deg0),
            crop: None,
            mask: None,
            key: None,
            effects: Vec::new(),
            opacity: u8::MAX,
            z_order: 0,
        }],
        animation: fm_model::SceneAnimation::default(),
    });
    let bus = bus_id(1);
    project.add_audio_bus(AudioBus {
        id: bus,
        name: "Program bus".into(),
        sends: Vec::new(),
    });
    project.add_output(Output {
        id: output_id(1),
        name: "Program output".into(),
        video_source: scene,
        audio_source: bus,
        startup: StartupPolicy::ReconcileDesiredState,
        required_capabilities: vec!["simulation.output".into()],
    });
    for (index, offset) in [1_u128, 2].into_iter().enumerate() {
        let target = StreamTarget::new(
            StreamTargetId::new(NonZeroU128::new(STREAM_ID_BASE + offset).unwrap()),
            format!("Destination {}", index + 1),
            StreamProtocol::Rtmp,
            StreamEndpoint::parse("127.0.0.1/live").unwrap(),
            Some(StreamKey::parse("live-key-0001").unwrap()),
            output_id(1),
        )
        .unwrap()
        .with_startup(StartupPolicy::ReconcileDesiredState)
        .set_running(false);
        project.add_stream_target_checked(target).unwrap();
    }
    let stored = StoredProject::from_project(
        project,
        RuntimeRouting {
            desired_program_id: Some(domain_input(1)),
            realized_program_id: Some(domain_input(1)),
            desired_preview_id: Some(domain_input(2)),
            realized_preview_id: Some(domain_input(2)),
        },
        ProjectPosition {
            revision: 0,
            state_epoch: 1,
            event_sequence: 0,
            frames_rendered: 0,
            runtime_generation: 0,
            clock_time_nanos: 0,
        },
        Vec::new(),
    )
    .unwrap();
    ProjectStore::new(path).unwrap().save(&stored).unwrap();
}

fn canonical_project() -> Project {
    canonical_project_at(1_280, 720)
}

fn canonical_project_at(width: u32, height: u32) -> Project {
    canonical_project_with_audio(width, height, false)
}

/// The canonical project as a native daemon accepts it: every simulated
/// input silent (native mode has no simulated sine audio) and the show's
/// audio in planar F32 at 48 kHz.
fn canonical_project_for_native() -> Project {
    canonical_project_with_audio(1_280, 720, true)
}

fn canonical_project_with_audio(width: u32, height: u32, native: bool) -> Project {
    let sine = |frequency_hz| {
        if native {
            SimulatedAudio::Silence
        } else {
            SimulatedAudio::Sine { frequency_hz }
        }
    };
    let audio = if native {
        AudioFormat {
            sample_rate: SampleRate::new(48_000).unwrap(),
            sample_format: SampleFormat::F32,
            channels: ChannelLayout::stereo(),
        }
    } else {
        AudioFormat {
            sample_rate: SampleRate::new(44_100).unwrap(),
            sample_format: SampleFormat::I24,
            channels: ChannelLayout::stereo(),
        }
    };
    let frame_rate = FrameRate::new(25, 1).unwrap();
    let mut project = Project::new(
        project_id(),
        "Process Test",
        ProjectSettings {
            frame_rate,
            video: VideoFormat {
                dimensions: VideoDimensions::new(width, height).unwrap(),
                frame_rate,
                pixel_format: PixelFormat::Rgba8,
                scan: ScanMode::Progressive,
                color: ColorMetadata::default(),
            },
            audio,
        },
    )
    .with_restart_policy(RestartPolicy::Always)
    // Recorder process tests start daemons with --record-program against this
    // fixture, so its authored desired recording flag is active. Without a
    // configured recorder the flag is inert durable state.
    .with_recording_desired(RecorderSlot::new(1).unwrap(), true);
    for (index, input) in [
        SimulatedInput::new(
            SimulatedVideo::Solid(SolidColor::new(12, 34, 56, 255)),
            sine(997),
        ),
        SimulatedInput::new(SimulatedVideo::Bars, SimulatedAudio::Silence),
        SimulatedInput::new(
            SimulatedVideo::Solid(SolidColor::new(210, 90, 30, 255)),
            sine(440),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let number = u128::try_from(index + 1).unwrap();
        project.add_input(Input {
            id: domain_input(number),
            name: format!("Simulated {number}"),
            kind: InputKind::Simulated(input),
            required_capabilities: vec![format!("simulation.source.{number}")],
        });
    }
    project.set_main_mix(MainMix::new(domain_input(1), domain_input(2)));
    project.add_scene(Scene {
        id: scene_id(1),
        name: "Program scene".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![Layer {
            id: fm_model::LayerId::new(2).unwrap(),
            name: "Source".into(),
            source: SourceRef::Input(domain_input(1)),
            enabled: true,
            geometry: LayerGeometry::new(0, 0, 1_280, 720, Rotation::Deg0),
            crop: None,
            mask: Some(RectMask::new(100, 50, 1_000, 600).inverted(true)),
            key: None,
            effects: Vec::new(),
            opacity: u8::MAX,
            z_order: 0,
        }],
        animation: fm_model::SceneAnimation::default(),
    });
    project.add_audio_bus(AudioBus {
        id: bus_id(1),
        name: "Program bus".into(),
        sends: Vec::new(),
    });
    project.add_output(Output {
        id: output_id(1),
        name: "Program output".into(),
        video_source: scene_id(1),
        audio_source: bus_id(1),
        startup: StartupPolicy::ReconcileDesiredState,
        required_capabilities: vec!["simulation.output".into()],
    });
    project
}

fn command(id: &str, key: &str, payload: CommandPayload) -> WireMessage {
    command_version(CURRENT_PROTOCOL_VERSION, id, key, payload)
}

fn command_version(
    protocol: ProtocolVersion,
    id: &str,
    key: &str,
    payload: CommandPayload,
) -> WireMessage {
    WireMessage::Command(CommandMessage {
        protocol,
        id: id.into(),
        idempotency_key: key.into(),
        expected_revision: None,
        deadline_ms: None,
        payload,
    })
}

fn project_id() -> ProjectId {
    ProjectId::new(NonZeroU128::new(PROJECT_ID).unwrap())
}

fn input(value: u128) -> WireInputId {
    WireInputId::from_domain(domain_input(value))
}

fn domain_input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(INPUT_ID_BASE + value).unwrap())
}

fn scene_id(value: u128) -> SceneId {
    SceneId::new(NonZeroU128::new(INPUT_ID_BASE + 100 + value).unwrap())
}

fn bus_id(value: u128) -> BusId {
    BusId::new(NonZeroU128::new(INPUT_ID_BASE + 200 + value).unwrap())
}

fn output_id(value: u128) -> OutputId {
    OutputId::new(NonZeroU128::new(INPUT_ID_BASE + 300 + value).unwrap())
}

fn stream_target(offset: u128) -> WireStreamTargetId {
    WireStreamTargetId::new(NonZeroU128::new(U64_MAX_ID + 500 + offset).unwrap())
}

/// A client that pipelines its commands and then half-closes its write side is
/// still owed an answer to every command the daemon already received.
#[test]
fn pipelined_commands_before_a_write_half_close_are_all_answered() {
    let directory = TestDirectory::new("half-close-pipelined");
    let project_path = directory.project_path();
    create_project(&project_path);

    let daemon = Daemon::start(&project_path);
    let mut client = daemon.connect();
    client
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    assert_eq!(client.handshake(None).current_revision, 0);
    client.receive_snapshot();

    let mut pipelined = encode_line(&command(
        "pipelined-preview",
        "pipelined-preview-key",
        CommandPayload::SelectPreview { input: input(3) },
    ))
    .unwrap();
    pipelined.push_str(
        &encode_line(&command(
            "pipelined-cut",
            "pipelined-cut-key",
            CommandPayload::Cut,
        ))
        .unwrap(),
    );
    client.writer.write_all(pipelined.as_bytes()).unwrap();
    client.writer.flush().unwrap();
    client.writer.shutdown(std::net::Shutdown::Write).unwrap();

    let mut results = Vec::new();
    loop {
        let mut line = String::new();
        match client.reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if let WireMessage::CommandResult(result) = decode_line(&line).unwrap() {
                    results.push(result);
                }
            }
            Err(error) => panic!("could not read daemon answers: {error}"),
        }
    }
    assert!(
        matches!(
            results.as_slice(),
            [
                CommandResult::Accepted { revision: 1, .. },
                CommandResult::Accepted { revision: 2, .. }
            ]
        ),
        "every pipelined command must be answered: {results:?}"
    );
    drop(client);
    daemon.wait_success();
    assert_eq!(
        ProjectStore::new(&project_path)
            .unwrap()
            .load()
            .unwrap()
            .position()
            .revision,
        2
    );
}

/// Reads records until `found` yields a value, failing after `timeout`.
fn receive_within<T>(
    client: &mut Client,
    timeout: Duration,
    expected: &str,
    mut found: impl FnMut(WireMessage) -> Option<T>,
) -> T {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(value) = found(client.receive()) {
            return value;
        }
    }
    panic!("timed out waiting for {expected}");
}

#[test]
#[allow(clippy::too_many_lines)]
fn simulated_studio_peer_receives_monitor_frames_and_integration_peer_none() {
    use fm_protocol::{MonitorFrameAssembler, MonitorFrameOrigin, MonitorImage, MonitorTap};

    let directory = TestDirectory::new("simulated-monitor-frames");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut integration = daemon.connect();
    integration.handshake(None);
    integration.receive_snapshot();

    let mut studio = daemon.connect();
    studio
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    studio.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Operator,
        resume_cursor: None,
    }));
    let WireMessage::HandshakeResponse(response) = studio.receive() else {
        panic!("expected handshake response");
    };
    assert!(matches!(
        response.outcome,
        HandshakeOutcome::Snapshot { .. }
    ));
    let server = response.server.clone();
    studio.receive_snapshot();

    let mut assemblers = [MonitorFrameAssembler::new(), MonitorFrameAssembler::new()];
    let mut assemble = |message: WireMessage| -> Option<MonitorImage> {
        let WireMessage::MonitorFrame(part) = message else {
            // Any other record mid-group would be an interleave violation.
            assert!(
                assemblers
                    .iter()
                    .all(|assembler| !assembler.is_in_progress())
            );
            return None;
        };
        assert_eq!(part.server, server);
        assert!(
            !assemblers[1 - part.tap.index()].is_in_progress(),
            "monitor frame groups interleaved"
        );
        assemblers[part.tap.index()].push(&part).unwrap()
    };

    let mut latest: [Option<MonitorImage>; 2] = [None, None];
    while latest.iter().any(Option::is_none) {
        let image = receive_within(&mut studio, Duration::from_secs(5), "monitor frames", |m| {
            assemble(m)
        });
        let index = image.tap.index();
        latest[index] = Some(image);
    }
    let [Some(preview), Some(program)] = latest else {
        unreachable!("both taps were received");
    };
    for image in [&preview, &program] {
        assert_eq!(image.origin, MonitorFrameOrigin::Simulated);
        assert_eq!((image.width, image.height), (640, 360));
    }
    assert_eq!(preview.input, input(2));
    assert_eq!(program.input, input(1));
    assert!(
        program
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [12, 34, 56, 255])
    );
    // The bars' first column is 75% white.
    assert_eq!(&preview.rgba[..4], &[191, 191, 191, 255]);

    studio.send(&command(
        "monitor-cut",
        "monitor-cut-key",
        CommandPayload::Cut,
    ));
    let cut = receive_within(
        &mut studio,
        Duration::from_secs(5),
        "program frame after Cut",
        |message| {
            assemble(message)
                .filter(|image| image.tap == MonitorTap::Program && image.input == input(2))
        },
    );
    assert!(cut.sequence > program.sequence);
    assert_eq!(&cut.rgba[..4], &[191, 191, 191, 255]);

    // The Integration peer saw the Cut's events but never a monitor frame.
    integration
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let mut integration_records = 0;
    loop {
        let mut line = String::new();
        match integration.reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let message = decode_line(&line).unwrap();
                assert!(
                    !matches!(message, WireMessage::MonitorFrame(_)),
                    "integration peers must not receive monitor frames"
                );
                integration_records += 1;
            }
        }
    }
    assert!(
        integration_records > 0,
        "the Cut was replicated to the integration peer"
    );

    drop(studio);
    drop(integration);
    daemon.stop();
}

/// A Studio peer whose Program and Preview monitor images can be awaited.
struct GradedMonitor {
    client: Client,
    assemblers: [fm_protocol::MonitorFrameAssembler; 2],
}

impl GradedMonitor {
    /// Connects a Studio peer as `role` and returns it with every record
    /// that followed its snapshot before the first monitor frame.
    fn connect(daemon: &Daemon, role: Role) -> (Self, fm_protocol::SnapshotMessage) {
        let mut client = daemon.connect();
        client
            .reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.send(&WireMessage::HandshakeRequest(HandshakeRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            build: "process-test".into(),
            client_type: ClientType::Studio,
            desired_role: role,
            resume_cursor: None,
        }));
        assert!(matches!(
            client.receive(),
            WireMessage::HandshakeResponse(_)
        ));
        let snapshot = client.receive_snapshot();
        (
            Self {
                client,
                assemblers: [
                    fm_protocol::MonitorFrameAssembler::new(),
                    fm_protocol::MonitorFrameAssembler::new(),
                ],
            },
            snapshot,
        )
    }

    /// The next `tap` image `accept` takes.
    fn image(
        &mut self,
        tap: fm_protocol::MonitorTap,
        expected: &str,
        accept: impl Fn(&fm_protocol::MonitorImage) -> bool,
    ) -> fm_protocol::MonitorImage {
        let assemblers = &mut self.assemblers;
        receive_within(
            &mut self.client,
            Duration::from_secs(10),
            expected,
            |message| {
                let WireMessage::MonitorFrame(part) = message else {
                    return None;
                };
                assemblers[part.tap.index()]
                    .push(&part)
                    .unwrap()
                    .filter(|image| image.tap == tap && accept(image))
            },
        )
    }
}

fn grey(pixel: [u8; 4]) -> bool {
    let [red, green, blue, _] = pixel.map(i16::from);
    (red - green).abs() <= 1 && (green - blue).abs() <= 1
}

fn all_pixels(image: &fm_protocol::MonitorImage, accept: impl Fn([u8; 4]) -> bool) -> bool {
    image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|pixel| accept(*pixel))
}

/// SW-019 stage 3 end to end on the simulated path: a LUT imported over
/// Protocol 2.28 and an input grade colour that input wherever it airs, a
/// program grade colours the composed Program monitor, every grade edit is
/// journaled, and after a restart the snapshot announces the same grading,
/// which renders the same picture from the bundled LUT file.
#[test]
#[allow(clippy::too_many_lines)]
fn grade_commands_change_monitor_output_and_survive_restart() {
    use fm_protocol::{GradeEntry, MonitorTap, WireGradeSource};

    const INVERT_CUBE: &str =
        "LUT_3D_SIZE 2\n1 1 1\n0 1 1\n1 0 1\n0 0 1\n1 1 0\n0 1 0\n1 0 0\n0 0 0\n";

    let directory = TestDirectory::new("grade-commands");
    let project_path = directory.project_path();
    create_project(&project_path);
    let lut = NonZeroU32::new(3).unwrap();
    let inverted = fm_grade::Grade {
        lut: Some(fm_grade::GradeLut::new(
            fm_model::lut_asset_uri(fm_model::LutId::new(lut)),
            1_000,
        )),
        ..fm_grade::Grade::IDENTITY
    };
    let monochrome = fm_grade::Grade {
        saturation_permille: 0,
        ..fm_grade::Grade::IDENTITY
    };

    let graded_program = {
        let daemon = Daemon::start_without_once(&project_path);
        let (mut monitor, snapshot) = GradedMonitor::connect(&daemon, Role::Graphics);
        assert_eq!(snapshot.grade_states, 0);
        // Program is the solid (12, 34, 56) input 1; Preview is bars.
        let program = monitor.image(MonitorTap::Program, "ungraded program", |_| true);
        assert!(all_pixels(&program, |pixel| pixel == [12, 34, 56, 255]));
        let preview = monitor.image(MonitorTap::Preview, "ungraded preview", |_| true);
        assert!(!all_pixels(&preview, grey), "bars have colour");

        // Viewers cannot grade.
        let mut viewer = daemon.connect();
        viewer.handshake_as(Role::Viewer, None);
        permission_denied(
            &mut viewer,
            "viewer-grade",
            CommandPayload::SetProgramGrade {
                source: None,
                gesture: None,
            },
        );

        for (id, payload) in [
            (
                "import",
                CommandPayload::ImportGradeLut {
                    lut,
                    name: "Invert".into(),
                    data: INVERT_CUBE.into(),
                },
            ),
            (
                "input-1",
                CommandPayload::SetInputGrade {
                    input: input(1),
                    source: Some(WireGradeSource::Inline(Box::new(inverted.clone()))),
                    gesture: None,
                },
            ),
            (
                "input-2",
                CommandPayload::SetInputGrade {
                    input: input(2),
                    source: Some(WireGradeSource::Inline(Box::new(monochrome.clone()))),
                    gesture: None,
                },
            ),
        ] {
            monitor
                .client
                .send(&command(id, &format!("{id}-key"), payload));
        }
        // The inverted input makes Program warm instead of blue; the
        // monochrome input grade makes the bars grey.
        let program = monitor.image(MonitorTap::Program, "inverted program", |image| {
            all_pixels(image, |[red, _, blue, _]| red > 200 && blue < 210)
        });
        assert_eq!(program.input, input(1));
        monitor.image(MonitorTap::Preview, "grey preview", |image| {
            all_pixels(image, grey)
        });

        monitor.client.send(&command(
            "program",
            "program-key",
            CommandPayload::SetProgramGrade {
                source: Some(WireGradeSource::Inline(Box::new(monochrome.clone()))),
                gesture: None,
            },
        ));
        let program = monitor.image(MonitorTap::Program, "monochrome program", |image| {
            all_pixels(image, grey)
        });
        drop(monitor);
        drop(viewer);
        daemon.stop();
        program.rgba[..4].to_vec()
    };

    // The manifest names the LUT and its file holds the imported text.
    let store = ProjectStore::new(&project_path).unwrap();
    let lut_file = store.assets_root().join("luts/3.cube");
    assert_eq!(std::fs::read_to_string(lut_file).unwrap(), INVERT_CUBE);

    let daemon = Daemon::start_without_once(&project_path);
    let (mut monitor, snapshot) = GradedMonitor::connect(&daemon, Role::Graphics);
    assert_eq!(snapshot.grade_states, 4);
    let mut entries = Vec::new();
    while entries.len() < 4 {
        if let WireMessage::GradeState(state) = monitor.client.receive() {
            assert_eq!(state.revision, snapshot.revision);
            entries.push(state.entry);
        }
    }
    assert!(matches!(
        &entries[0],
        GradeEntry::Lut { lut: id, size: 2, .. } if *id == lut
    ));
    assert_eq!(
        entries[1..],
        [
            GradeEntry::Input {
                input: input(1),
                source: WireGradeSource::Inline(Box::new(inverted)),
            },
            GradeEntry::Input {
                input: input(2),
                source: WireGradeSource::Inline(Box::new(monochrome)),
            },
            GradeEntry::Program {
                source: WireGradeSource::Inline(Box::new(fm_grade::Grade {
                    saturation_permille: 0,
                    ..fm_grade::Grade::IDENTITY
                })),
            },
        ]
    );
    let program = monitor.image(MonitorTap::Program, "restored program", |_| true);
    assert_eq!(&program.rgba[..4], &graded_program[..]);
    assert!(all_pixels(&program, grey));

    // Clearing the program grade is journaled like any edit and undoable.
    monitor.client.send(&command(
        "clear",
        "clear-key",
        CommandPayload::SetProgramGrade {
            source: None,
            gesture: None,
        },
    ));
    monitor.image(MonitorTap::Program, "ungraded program again", |image| {
        all_pixels(image, |[red, _, blue, _]| red > blue + 20)
    });
    monitor.client.send(&command(
        "undo",
        "undo-key",
        CommandPayload::Undo {
            expected_edit: None,
        },
    ));
    monitor.image(
        MonitorTap::Program,
        "program grade restored by undo",
        |image| all_pixels(image, grey),
    );
    drop(monitor);
    daemon.stop();
}

/// SW-019, Protocol 2.35 end to end on the simulated path: a scene layer
/// grade addressed by its scene colours that layer on the Program monitor
/// (after its input's grade), is replicated as a `grade_changed` layer
/// change, and after a restart the snapshot announces it as a `grade_state`
/// layer record and renders the same picture. A layer of a scene no Scene
/// input shows is graded, replicated, and restored the same way.
#[test]
#[allow(clippy::too_many_lines)]
fn scene_layer_grades_colour_the_scene_and_survive_restart() {
    use fm_protocol::{
        GradeChange, GradeEntry, MonitorTap, WireGradeSource, WireSceneId, WireSceneLayerId,
    };

    fn corner(image: &fm_protocol::MonitorImage) -> [u8; 4] {
        // Monitor (5, 5) is project (15, 15): inside layer 2 and outside
        // its inverted mask, so it shows input 1.
        let offset = (5 * usize::from(image.width) + 5) * 4;
        image.rgba[offset..offset + 4].try_into().unwrap()
    }

    let directory = TestDirectory::new("layer-grades");
    let project_path = directory.project_path();
    create_scene_program_project(&project_path);
    // Scene 2 nests scene 1 but no Scene input shows it.
    let store = ProjectStore::new(&project_path).unwrap();
    let stored = store.load().unwrap();
    let mut project = stored.project().clone();
    let mut spare = project.scene(scene_id(1)).unwrap().clone();
    spare.id = scene_id(2);
    spare.name = "Spare scene".into();
    spare.layers[0].source = SourceRef::Scene(scene_id(1));
    project.add_scene(spare);
    let routing = RuntimeRouting {
        desired_program_id: Some(domain_input(4)),
        realized_program_id: Some(domain_input(4)),
        desired_preview_id: Some(domain_input(2)),
        realized_preview_id: Some(domain_input(2)),
    };
    store
        .save(
            &StoredProject::from_project(project, routing, stored.position(), Vec::new()).unwrap(),
        )
        .unwrap();
    let scene = WireSceneId::from_domain(scene_id(1));
    let spare = WireSceneId::from_domain(scene_id(2));
    let layer = WireSceneLayerId::new(NonZeroU32::new(2).unwrap());
    let monochrome = fm_grade::Grade {
        saturation_permille: 0,
        ..fm_grade::Grade::IDENTITY
    };
    let warm = fm_grade::Grade {
        white_balance: fm_grade::WhiteBalance {
            temperature: 300,
            ..fm_grade::Grade::IDENTITY.white_balance
        },
        ..fm_grade::Grade::IDENTITY
    };

    let graded = {
        let daemon = Daemon::start_without_once(&project_path);
        let (mut monitor, snapshot) = GradedMonitor::connect(&daemon, Role::Graphics);
        assert_eq!(snapshot.grade_states, 0);
        assert_eq!(snapshot.layout_scenes, [scene, spare]);
        let program = monitor.image(MonitorTap::Program, "ungraded scene", |image| {
            corner(image) == [12, 34, 56, 255]
        });
        assert_eq!(program.input, input(4));

        monitor.client.send(&command(
            "layer",
            "layer-key",
            CommandPayload::SetLayerGrade {
                scene,
                layer,
                source: Some(WireGradeSource::Inline(Box::new(monochrome.clone()))),
                gesture: None,
            },
        ));
        // Monitor parts keep feeding their assemblers, so no group is torn.
        let assemblers = &mut monitor.assemblers;
        let changed = receive_within(
            &mut monitor.client,
            Duration::from_secs(10),
            "layer grade change",
            |message| match message {
                WireMessage::Event(event) => match event.payload {
                    fm_protocol::EventPayload::GradeChanged(change) => Some(change),
                    _ => None,
                },
                WireMessage::MonitorFrame(part) => {
                    assemblers[part.tap.index()].push(&part).unwrap();
                    None
                }
                _ => None,
            },
        );
        assert_eq!(
            changed,
            GradeChange::Layer {
                scene,
                layer,
                source: Some(WireGradeSource::Inline(Box::new(monochrome.clone()))),
            }
        );
        let program = monitor.image(MonitorTap::Program, "grey scene layer", |image| {
            let pixel = corner(image);
            grey(pixel) && pixel != [12, 34, 56, 255]
        });

        // The unshown scene's layer is addressed by its scene alone.
        monitor.client.send(&command(
            "spare",
            "spare-key",
            CommandPayload::SetLayerGrade {
                scene: spare,
                layer,
                source: Some(WireGradeSource::Inline(Box::new(warm.clone()))),
                gesture: None,
            },
        ));
        let assemblers = &mut monitor.assemblers;
        let changed = receive_within(
            &mut monitor.client,
            Duration::from_secs(10),
            "unshown scene layer grade change",
            |message| match message {
                WireMessage::Event(event) => match event.payload {
                    fm_protocol::EventPayload::GradeChanged(change) => Some(change),
                    _ => None,
                },
                WireMessage::MonitorFrame(part) => {
                    assemblers[part.tap.index()].push(&part).unwrap();
                    None
                }
                _ => None,
            },
        );
        assert_eq!(
            changed,
            GradeChange::Layer {
                scene: spare,
                layer,
                source: Some(WireGradeSource::Inline(Box::new(warm.clone()))),
            }
        );
        drop(monitor);
        daemon.stop();
        corner(&program)
    };

    let daemon = Daemon::start_without_once(&project_path);
    let (mut monitor, snapshot) = GradedMonitor::connect(&daemon, Role::Graphics);
    assert_eq!(snapshot.grade_states, 2);
    let mut entries = Vec::new();
    while entries.len() < 2 {
        if let WireMessage::GradeState(state) = monitor.client.receive() {
            assert_eq!(state.revision, snapshot.revision);
            entries.push(state.entry);
        }
    }
    assert_eq!(
        entries,
        [
            GradeEntry::Layer {
                scene,
                layer,
                source: WireGradeSource::Inline(Box::new(monochrome)),
            },
            GradeEntry::Layer {
                scene: spare,
                layer,
                source: WireGradeSource::Inline(Box::new(warm)),
            },
        ]
    );
    monitor.image(MonitorTap::Program, "restored layer grade", |image| {
        corner(image) == graded
    });
    drop(monitor);
    daemon.stop();
}

/// SW-006, Protocol 2.39 end to end on the simulated path: a live scene
/// layer edit moves, tilts and re-anchors the layer a Scene input shows on
/// Program, is replicated as `scene_layout_changed` with the scene's whole
/// layout, changes the Program monitor picture, and after a restart the
/// snapshot's `scene_layout_state` carries the edited layer and the
/// monitor renders the same picture.
#[test]
#[allow(clippy::too_many_lines)]
fn scene_layer_edits_change_the_monitor_and_survive_restart() {
    use fm_protocol::{
        MonitorTap, SceneLayerEdit, SceneLayerOperation, WireLayerGeometry, WireSceneId,
        WireSceneLayerId,
    };

    fn corner(image: &fm_protocol::MonitorImage) -> [u8; 4] {
        // Monitor (5, 5) is project (15, 15): inside layer 2 before the
        // edit (input 1), on the black scene background after it.
        let offset = (5 * usize::from(image.width) + 5) * 4;
        image.rgba[offset..offset + 4].try_into().unwrap()
    }

    let directory = TestDirectory::new("layer-edits");
    let project_path = directory.project_path();
    create_scene_program_project(&project_path);
    let scene = WireSceneId::from_domain(scene_id(1));
    let layer = WireSceneLayerId::new(NonZeroU32::new(2).unwrap());
    let geometry = WireLayerGeometry {
        x: 400,
        y: 200,
        width: 1_280,
        height: 720,
        quarter_turns: 0,
        tilt_millidegrees: 10_000,
        anchor_x: 0,
        anchor_y: 0,
    };

    let edited = {
        let daemon = Daemon::start_without_once(&project_path);
        let (mut monitor, _) = GradedMonitor::connect(&daemon, Role::Graphics);
        monitor.image(MonitorTap::Program, "unedited scene", |image| {
            corner(image) == [12, 34, 56, 255]
        });

        monitor.client.send(&command(
            "layer",
            "layer-key",
            CommandPayload::SceneLayer(SceneLayerEdit {
                scene,
                layer,
                operation: SceneLayerOperation::SetGeometry(geometry),
                continues: false,
                gesture: 0,
            }),
        ));
        // Monitor parts keep feeding their assemblers, so no group is torn.
        let assemblers = &mut monitor.assemblers;
        let (edit, layout) = receive_within(
            &mut monitor.client,
            Duration::from_secs(10),
            "scene layout change",
            |message| match message {
                WireMessage::Event(event) => match event.payload {
                    EventPayload::SceneLayoutChanged { edit, layout } => Some((edit, layout)),
                    _ => None,
                },
                WireMessage::MonitorFrame(part) => {
                    assemblers[part.tap.index()].push(&part).unwrap();
                    None
                }
                _ => None,
            },
        );
        assert_eq!(edit.scene, scene);
        assert_eq!(edit.layer, layer);
        assert_eq!(layout.layers.len(), 1);
        assert_eq!(layout.layers[0].geometry(), geometry);
        let program = monitor.image(MonitorTap::Program, "moved scene layer", |image| {
            corner(image) == [0, 0, 0, 255]
        });
        drop(monitor);
        daemon.stop();
        program.rgba
    };

    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Graphics,
        resume_cursor: None,
    }));
    assert!(matches!(
        client.receive(),
        WireMessage::HandshakeResponse(_)
    ));
    let WireMessage::Snapshot(snapshot) = client.receive() else {
        panic!("expected snapshot");
    };
    assert_eq!(snapshot.layout_scenes, [scene]);
    let mut monitor = GradedMonitor {
        client,
        assemblers: [
            fm_protocol::MonitorFrameAssembler::new(),
            fm_protocol::MonitorFrameAssembler::new(),
        ],
    };
    let assemblers = &mut monitor.assemblers;
    let restored = receive_within(
        &mut monitor.client,
        Duration::from_secs(10),
        "restored scene layout",
        |message| match message {
            WireMessage::SceneLayoutState(state) => Some(state),
            WireMessage::MonitorFrame(part) => {
                assemblers[part.tap.index()].push(&part).unwrap();
                None
            }
            _ => None,
        },
    );
    assert_eq!(restored.scene, scene);
    assert_eq!(restored.layout.layers[0].geometry(), geometry);
    monitor.image(MonitorTap::Program, "restored layer edit", |image| {
        corner(image) == [0, 0, 0, 255] && image.rgba == edited
    });
    drop(monitor);
    daemon.stop();
}

/// SW-006: an alias input renders its target, so a live layer edit adding
/// an alias of the Scene input showing the edited scene is refused at once
/// with the cycle reason (not accepted and then failing to persist), and
/// the daemon keeps serving edits.
#[test]
fn a_live_layer_drawing_an_alias_of_its_own_scene_is_a_refused_cycle() {
    use fm_protocol::{
        SceneLayerEdit, SceneLayerOperation, WireSceneId, WireSceneLayerId, WireSceneLayerOutline,
        WireSceneLayerSource,
    };

    let directory = TestDirectory::new("layer-alias-cycle");
    let project_path = directory.project_path();
    create_scene_program_project(&project_path);
    {
        // Input 5 renders Scene input 4, which shows scene 1.
        let store = ProjectStore::new(&project_path).unwrap();
        let stored = store.load().unwrap();
        let mut project = stored.project().clone();
        project.add_input(Input {
            id: domain_input(5),
            name: "Scene again".into(),
            kind: InputKind::Alias {
                target: domain_input(4),
                crop: None,
                effects: Vec::new(),
                opacity: u8::MAX,
                mask: None,
            },
            required_capabilities: Vec::new(),
        });
        let routing = RuntimeRouting {
            desired_program_id: Some(domain_input(4)),
            realized_program_id: Some(domain_input(4)),
            desired_preview_id: Some(domain_input(2)),
            realized_preview_id: Some(domain_input(2)),
        };
        let updated =
            StoredProject::from_project(project, routing, stored.position(), Vec::new()).unwrap();
        store.save(&updated).unwrap();
    }
    let scene = WireSceneId::from_domain(scene_id(1));
    let add = |id: u32, source: u128| {
        let layer = WireSceneLayerId::new(NonZeroU32::new(id).unwrap());
        CommandPayload::SceneLayer(SceneLayerEdit {
            scene,
            layer,
            operation: SceneLayerOperation::Add {
                index: 0,
                spec: Box::new(WireSceneLayerOutline {
                    id: layer,
                    name: format!("Layer {id}"),
                    source: WireSceneLayerSource::Input(WireInputId::from_domain(domain_input(
                        source,
                    ))),
                    x: 0,
                    y: 0,
                    width: 640,
                    height: 360,
                    quarter_turns: 0,
                    opacity: 255,
                    enabled: true,
                    tilt_millidegrees: 0,
                    anchor_x: 5_000,
                    anchor_y: 5_000,
                    z_order: 0,
                    crop: None,
                    key: None,
                    effects: Vec::new(),
                    mask: None,
                }),
            },
            continues: false,
            gesture: 0,
        })
    };

    let daemon = Daemon::start_without_once(&project_path);
    let mut client = daemon.connect();
    client.handshake_as(Role::Graphics, None);
    client.send(&command("cycle", "cycle-key", add(7, 5)));
    let result = client.next_result();
    assert!(
        matches!(
            &result,
            CommandResult::Rejected { code, fields, .. }
                if code == "invalid_command"
                    && fields.iter().any(|field| field.code == "source_cycle")
        ),
        "{result:?}"
    );
    // The daemon still takes (and persists) a valid edit.
    client.send(&command("leaf", "leaf-key", add(7, 1)));
    assert!(matches!(client.next_result(), CommandResult::Accepted { ref id, .. } if id == "leaf"));
    assert!(matches!(
        next_event_payload(&mut client),
        fm_protocol::EventPayload::SceneLayoutChanged { layout, .. } if layout.layers.len() == 2
    ));
    drop(client);
    daemon.stop();
}

const TITLE_TEMPLATE_KEY: &str = "titles/process-title.fmtitle";

/// The stored template of the process title: one rectangle at (200, 100)
/// sized 400x200, tinted by color field 1, on a transparent 1280x720
/// canvas, unanimated.
fn process_title_template() -> fm_titles::TitleTemplate {
    use fm_titles::{
        Bounds, Color, Element, ElementId, ElementKind, FieldDefinition, FieldId, FieldValue,
        Style, TemplateId, TitleTemplate,
    };

    let field = FieldId::new(NonZeroU128::new(1).unwrap());
    TitleTemplate {
        id: TemplateId::new(NonZeroU128::new(1).unwrap()),
        name: "Process title".into(),
        width: 1_280,
        height: 720,
        background: Color::TRANSPARENT,
        fields: vec![FieldDefinition {
            id: field,
            name: "Bar".into(),
            default: FieldValue::Color(Color::new(1, 2, 3, 255)),
            exposed: true,
        }],
        elements: vec![Element {
            id: ElementId::new(NonZeroU128::new(1).unwrap()),
            name: "Bar".into(),
            bounds: Bounds {
                x: 200,
                y: 100,
                width: 400,
                height: 200,
            },
            z_index: 0,
            visible: true,
            style: Style::default(),
            color_field: Some(field),
            kind: ElementKind::Rectangle,
        }],
        animation: fm_titles::TitleAnimation::default(),
    }
}

/// The canonical 1280x720 project plus title input 4 (realized Preview)
/// whose stored template draws one rectangle at (200, 100) sized 400x200,
/// tinted by color field 1, on a transparent background. No font is needed.
fn create_title_project(path: &Path) {
    create_title_project_with(path, process_title_template());
}

/// [`create_title_project`] with `template` stored for title input 4.
fn create_title_project_with(path: &Path, template: fm_titles::TitleTemplate) {
    let store = ProjectStore::new(path).unwrap();
    let document = fm_persistence::encode_title_template(&fm_persistence::StoredTitleTemplate {
        template,
        fonts: Vec::new(),
        clocks: Vec::new(),
    })
    .unwrap();
    let template_path = store.assets_root().join(TITLE_TEMPLATE_KEY);
    fs::create_dir_all(template_path.parent().unwrap()).unwrap();
    fs::write(&template_path, document).unwrap();

    let mut project = canonical_project();
    project.add_input(Input {
        id: domain_input(4),
        name: "Lower third".into(),
        kind: InputKind::Title(fm_model::TitleInput {
            template_uri: format!("asset://{TITLE_TEMPLATE_KEY}"),
            field_revision: 3,
            fields: vec![fm_model::TitleFieldEntry {
                id: fm_model::TitleFieldId::new(NonZeroU128::new(1).unwrap()),
                value: fm_model::TitleFieldValue::Color(Rgba8::new(230, 20, 140, 255)),
                revision: 0,
            }],
        }),
        required_capabilities: Vec::new(),
    });
    project.set_main_mix(MainMix::new(domain_input(1), domain_input(4)));
    let project = StoredProject::from_project(
        project,
        RuntimeRouting {
            desired_program_id: Some(domain_input(1)),
            realized_program_id: Some(domain_input(1)),
            desired_preview_id: Some(domain_input(4)),
            realized_preview_id: Some(domain_input(4)),
        },
        ProjectPosition {
            revision: 0,
            state_epoch: 1,
            event_sequence: 0,
            frames_rendered: 0,
            runtime_generation: 0,
            clock_time_nanos: 0,
        },
        Vec::new(),
    )
    .unwrap();
    store.save(&project).unwrap();
}

const IMAGE_TITLE_TEMPLATE_KEY: &str = "titles/process-image.fmtitle";

fn process_image_title_template() -> fm_titles::TitleTemplate {
    use fm_titles::{
        Bounds, Color, Element, ElementId, ElementKind, FieldDefinition, FieldId, FieldValue,
        ImageFilter, ImageFit, Style, TemplateId, TitleTemplate,
    };

    let field = FieldId::new(NonZeroU128::new(1).unwrap());
    TitleTemplate {
        id: TemplateId::new(NonZeroU128::new(1).unwrap()),
        name: "Image title".into(),
        width: 64,
        height: 36,
        background: Color::TRANSPARENT,
        fields: vec![FieldDefinition {
            id: field,
            name: "Logo".into(),
            default: FieldValue::Image(fm_titles::ImageSource::new("asset://images/default.png")),
            exposed: true,
        }],
        elements: vec![Element {
            id: ElementId::new(NonZeroU128::new(1).unwrap()),
            name: "Logo".into(),
            bounds: Bounds {
                x: 8,
                y: 8,
                width: 16,
                height: 8,
            },
            z_index: 0,
            visible: true,
            style: Style::default(),
            color_field: None,
            kind: ElementKind::Image {
                field,
                fit: ImageFit::Stretch,
                filter: ImageFilter::Nearest,
            },
        }],
        animation: fm_titles::TitleAnimation::default(),
    }
}

fn create_image_title_project(path: &Path) {
    let store = ProjectStore::new(path).unwrap();
    let images = store.assets_root().join("images");
    fs::create_dir_all(&images).unwrap();
    image::RgbaImage::from_pixel(2, 1, image::Rgba([1, 2, 3, 255]))
        .save(images.join("default.png"))
        .unwrap();
    let document = fm_persistence::encode_title_template(&fm_persistence::StoredTitleTemplate {
        template: process_image_title_template(),
        fonts: Vec::new(),
        clocks: Vec::new(),
    })
    .unwrap();
    let template_path = store.assets_root().join(IMAGE_TITLE_TEMPLATE_KEY);
    fs::create_dir_all(template_path.parent().unwrap()).unwrap();
    fs::write(&template_path, document).unwrap();

    let mut project = canonical_project();
    project.add_input(Input {
        id: domain_input(4),
        name: "Logo".into(),
        kind: InputKind::Title(fm_model::TitleInput {
            template_uri: format!("asset://{IMAGE_TITLE_TEMPLATE_KEY}"),
            field_revision: 1,
            fields: vec![fm_model::TitleFieldEntry {
                id: fm_model::TitleFieldId::new(NonZeroU128::new(1).unwrap()),
                value: fm_model::TitleFieldValue::Image {
                    asset_uri: "asset://images/default.png".into(),
                },
                revision: 0,
            }],
        }),
        required_capabilities: Vec::new(),
    });
    project.set_main_mix(MainMix::new(domain_input(1), domain_input(4)));
    let project = StoredProject::from_project(
        project,
        RuntimeRouting {
            desired_program_id: Some(domain_input(1)),
            realized_program_id: Some(domain_input(1)),
            desired_preview_id: Some(domain_input(4)),
            realized_preview_id: Some(domain_input(4)),
        },
        ProjectPosition {
            revision: 0,
            state_epoch: 1,
            event_sequence: 0,
            frames_rendered: 0,
            runtime_generation: 0,
            clock_time_nanos: 0,
        },
        Vec::new(),
    )
    .unwrap();
    store.save(&project).unwrap();
}

/// Whether `image` is `inside` exactly on `x0..x1` x `y0..y1` and `outside`
/// everywhere else.
fn shows_rectangle(
    image: &fm_protocol::MonitorImage,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
    inside: [u8; 4],
    outside: [u8; 4],
) -> bool {
    image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .all(|(index, pixel)| {
            let x = index % usize::from(image.width);
            let y = index / usize::from(image.width);
            let expected = if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                inside
            } else {
                outside
            };
            *pixel == expected
        })
}

#[test]
fn simulated_monitor_shows_title_inputs_and_title_overlays() {
    use fm_protocol::{MonitorFrameAssembler, MonitorImage, MonitorTap, WireOverlayChannelId};

    let directory = TestDirectory::new("simulated-title-monitor");
    let project_path = directory.project_path();
    create_title_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut studio = daemon.connect();
    studio
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    studio.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Operator,
        resume_cursor: None,
    }));
    assert!(matches!(
        studio.receive(),
        WireMessage::HandshakeResponse(_)
    ));
    studio.receive_snapshot();

    let mut assemblers = [MonitorFrameAssembler::new(), MonitorFrameAssembler::new()];
    let mut assemble = |message: WireMessage| -> Option<MonitorImage> {
        let WireMessage::MonitorFrame(part) = message else {
            return None;
        };
        assemblers[part.tap.index()].push(&part).unwrap()
    };
    // The 1280x720 template rectangle lands on (100, 50)..(300, 150) of the
    // 640x360 monitor picture.
    let bar = (100, 50, 300, 150);
    let title = [230, 20, 140, 255];

    // Preview shows the title's persisted field values over black.
    let preview = receive_within(
        &mut studio,
        Duration::from_secs(10),
        "title preview frame",
        |message| assemble(message).filter(|image| image.tap == MonitorTap::Preview),
    );
    assert_eq!(preview.input, input(4));
    assert_eq!((preview.width, preview.height), (640, 360));
    assert!(shows_rectangle(&preview, bar, title, [0, 0, 0, 255]));

    // Taking the title on overlay channel 1 composites it over Program.
    studio.send(&command(
        "title-overlay",
        "title-overlay-key",
        CommandPayload::TakeOverlay {
            channel: WireOverlayChannelId::new(1).unwrap(),
            source: input(4),
        },
    ));
    let program = receive_within(
        &mut studio,
        Duration::from_secs(10),
        "program frame with the title overlay",
        |message| {
            assemble(message).filter(|image| {
                image.tap == MonitorTap::Program
                    && shows_rectangle(image, bar, title, [12, 34, 56, 255])
            })
        },
    );
    assert_eq!(program.input, input(1));

    drop(studio);
    daemon.stop();
}

/// A 1080p project whose Program is a Scene input over simulated sources, so
/// every Studio monitor picture of Program is a CPU Scene composition.
fn create_scene_program_project(path: &Path) {
    let mut project = canonical_project_at(1_920, 1_080);
    project.add_input(Input {
        id: domain_input(4),
        name: "Program scene".into(),
        kind: InputKind::Scene {
            scene_id: scene_id(1),
            audio_source: None,
        },
        required_capabilities: Vec::new(),
    });
    project.set_main_mix(MainMix::new(domain_input(4), domain_input(2)));
    let project = StoredProject::from_project(
        project,
        RuntimeRouting {
            desired_program_id: Some(domain_input(4)),
            realized_program_id: Some(domain_input(4)),
            desired_preview_id: Some(domain_input(2)),
            realized_preview_id: Some(domain_input(2)),
        },
        ProjectPosition {
            revision: 0,
            state_epoch: 1,
            event_sequence: 0,
            frames_rendered: 0,
            runtime_generation: 0,
            clock_time_nanos: 0,
        },
        Vec::new(),
    )
    .unwrap();
    ProjectStore::new(path).unwrap().save(&project).unwrap();
}

/// Receives the next state-bearing session event before `deadline`, skipping
/// lossy monitor frame parts.
#[cfg(unix)]
fn next_session_event(session: &mut TcpSession, deadline: Instant, expected: &str) -> SessionEvent {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for {expected}; the session loop was blocked"
        );
        match session
            .receive_timeout(remaining.min(Duration::from_millis(25)))
            .unwrap()
        {
            None | Some(SessionEvent::MonitorFrame { .. }) => {}
            Some(event) => return event,
        }
    }
}

/// Regression for a Studio session drop on Stinger ASSIGN against a
/// simulated daemon: with a Scene on Program, the session loop composed the
/// Scene's monitor picture (seconds of CPU work in a debug build) between
/// executing the command and writing its result. Studio's bounded command
/// wait expired, it treated the silent session as dead and reconnected. The
/// acknowledgement, its durable event, and its runtime event must never wait
/// for monitor rendering, and the session must stay up afterwards.
#[cfg(unix)]
#[test]
fn studio_stinger_assignment_is_acknowledged_while_a_scene_monitor_composes() {
    // Well under Studio's own command wait; the blocking composition alone
    // exceeded it.
    const ACKNOWLEDGEMENT_BOUND: Duration = Duration::from_secs(2);

    let directory = TestDirectory::new("studio-stinger-assignment");
    let project_path = directory.project_path();
    create_scene_program_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut session = TcpSession::new(
        ProtocolClient::new(ClientConfig::new(
            "process-test",
            ClientType::Studio,
            Role::Operator,
            "studio-client",
            project_id(),
        ))
        .unwrap(),
    );
    assert!(matches!(
        session
            .connect(daemon.address, Duration::from_secs(5))
            .unwrap(),
        SessionEvent::Connected { .. }
    ));

    // A composed Program picture proves monitor demand is active, so the
    // accepted command below changes the revision a composition depends on.
    let first_frame = Instant::now() + Duration::from_mins(1);
    loop {
        assert!(Instant::now() < first_frame, "no Program monitor frame");
        if let Some(SessionEvent::MonitorFrame {
            tap: fm_protocol::MonitorTap::Program,
            complete: true,
        }) = session.receive_timeout(Duration::from_millis(25)).unwrap()
        {
            break;
        }
    }

    let command = session
        .queue_command(
            CommandPayload::ConfigureStinger {
                slot: WireStingerSlotId::new(1).unwrap(),
                media_input: input(3),
                preload: true,
                cut_point_frames: 15,
                audio_policy: StingerAudioPolicy::MixWithProgram,
                missing_media_fallback: StingerMissingMediaFallback::Cut,
            },
            "studio-stinger-assign",
            Some(0),
            None,
        )
        .unwrap();
    session.flush().unwrap();
    let deadline = Instant::now() + ACKNOWLEDGEMENT_BOUND;

    let SessionEvent::CommandResult {
        result: CommandResult::Accepted { id, revision, .. },
        ..
    } = next_session_event(&mut session, deadline, "the assignment result")
    else {
        panic!("expected the assignment to be accepted");
    };
    assert_eq!((id.as_str(), revision), (command.id.as_str(), 1));
    assert!(matches!(
        next_session_event(&mut session, deadline, "the Stinger slot event"),
        SessionEvent::Event { event, .. }
            if event.cursor.revision == 1
                && matches!(
                    &event.payload,
                    EventPayload::StingerSlotsChanged { stingers, .. }
                        if stingers.len() == 1 && stingers[0].media_input == input(3)
                )
    ));
    assert!(matches!(
        next_session_event(&mut session, deadline, "the realization event"),
        SessionEvent::RuntimeEvent { event, .. } if event.revision == 1
    ));

    // The same session keeps answering: it was never dropped.
    let sent_at_ms = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    let heartbeat = session.queue_heartbeat(sent_at_ms).unwrap();
    session.flush().unwrap();
    let deadline = Instant::now() + ACKNOWLEDGEMENT_BOUND;
    assert!(matches!(
        next_session_event(&mut session, deadline, "the heartbeat acknowledgement"),
        SessionEvent::HeartbeatAcknowledged { acknowledgement }
            if acknowledgement.heartbeat_sequence == heartbeat.sequence
    ));
    assert!(session.is_connected());
    assert_eq!(
        session.client().model().view().unwrap().stingers.len(),
        1,
        "the replicated view holds the assigned slot"
    );
    daemon.stop();
}

/// Reads until the durable event at `revision`, skipping runtime records.
fn durable_event_at(client: &mut Client, revision: u64) -> fm_protocol::EventMessage {
    loop {
        match client.receive() {
            WireMessage::Event(event) if event.cursor.revision == revision => return event,
            WireMessage::Event(event) => {
                assert!(
                    event.cursor.revision < revision,
                    "skipped past revision {revision}: {event:?}"
                );
            }
            _ => {}
        }
    }
}

fn accepted_revision(client: &mut Client, expected_id: &str) -> u64 {
    match client.next_result() {
        CommandResult::Accepted { id, revision, .. } if id == expected_id => revision,
        other => panic!("expected {expected_id} to be accepted, got {other:?}"),
    }
}

fn snapshot_of(daemon: &Daemon, role: Role) -> fm_protocol::SnapshotMessage {
    let mut client = daemon.connect();
    client.handshake_as(role, None);
    client.receive_snapshot()
}

fn input_name(snapshot: &fm_protocol::SnapshotMessage, id: u128) -> String {
    snapshot
        .inputs
        .iter()
        .find(|status| status.input == input(id))
        .unwrap()
        .name
        .clone()
}

/// Protocol 2.22 undo/redo and the edit padlock, end to end through the
/// daemon: a rename is undone and redone (each carrying the post-revision
/// history summary), the padlock refuses project edits with a stable reason
/// while live switching still cuts, and the journaled history survives a
/// kill plus recovery as the resolved edits (session history does not).
#[test]
#[allow(clippy::too_many_lines)]
fn undo_redo_and_padlock_round_trip_through_the_daemon() {
    use fm_protocol::{EditHistoryStatus, EditLockScope};

    let directory = TestDirectory::new("undo-redo-padlock");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let initial = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(initial.edit_history, EditHistoryStatus::EMPTY);
    assert!(!initial.edit_locks.project);

    let mut admin = daemon.connect();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();

    // An empty history refuses undo with the stable engine code.
    admin.send(&command(
        "undo-empty",
        "undo-empty-key",
        CommandPayload::Undo {
            expected_edit: None,
        },
    ));
    assert!(matches!(
        admin.next_result(),
        CommandResult::Rejected { fields, .. }
            if fields.first().map(|field| field.code.as_str()) == Some("nothing_to_undo")
    ));

    admin.send(&command(
        "rename",
        "rename-key",
        CommandPayload::RenameInput {
            input: input(1),
            name: "Camera Left".into(),
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "rename"), 1);
    let renamed = durable_event_at(&mut admin, 1);
    assert_eq!(
        renamed.edit_history,
        EditHistoryStatus {
            undo_depth: 1,
            next_undo: Some(1),
            redo_depth: 0,
            next_redo: None,
        }
    );

    admin.send(&command(
        "undo",
        "undo-key",
        CommandPayload::Undo {
            expected_edit: Some(1),
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "undo"), 2);
    let undone = durable_event_at(&mut admin, 2);
    assert!(matches!(
        undone.payload,
        EventPayload::InputRenamed { input: id, ref name } if id == input(1) && name == "Input 1"
    ));
    assert_eq!(
        undone.edit_history,
        EditHistoryStatus {
            undo_depth: 0,
            next_undo: None,
            redo_depth: 1,
            next_redo: Some(1),
        }
    );

    admin.send(&command(
        "redo",
        "redo-key",
        CommandPayload::Redo {
            expected_edit: Some(1),
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "redo"), 3);
    let redone = durable_event_at(&mut admin, 3);
    assert!(matches!(
        redone.payload,
        EventPayload::InputRenamed { input: id, ref name }
            if id == input(1) && name == "Camera Left"
    ));
    assert_eq!(redone.edit_history.undo_depth, 1);
    assert_eq!(redone.edit_history.redo_depth, 0);

    admin.send(&command(
        "lock",
        "lock-key",
        CommandPayload::SetEditLock {
            scope: EditLockScope::Project,
            locked: true,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "lock"), 4);
    let locked = durable_event_at(&mut admin, 4);
    assert!(matches!(
        locked.payload,
        EventPayload::EditLockChanged {
            scope: EditLockScope::Project,
            locked: true,
        }
    ));
    let locked_snapshot = snapshot_of(&daemon, Role::Viewer);
    assert!(locked_snapshot.edit_locks.project);
    assert_eq!(locked_snapshot.edit_history.undo_depth, 1);

    // The padlock refuses project edits and history with stable codes...
    for (id, payload) in [
        (
            "rename-locked",
            CommandPayload::RenameInput {
                input: input(1),
                name: "Refused".into(),
            },
        ),
        (
            "undo-locked",
            CommandPayload::Undo {
                expected_edit: None,
            },
        ),
    ] {
        admin.send(&command(id, &format!("{id}-key"), payload));
        assert!(matches!(
            admin.next_result(),
            CommandResult::Rejected { fields, current_revision: 4, .. }
                if fields.first().map(|field| field.code.as_str()) == Some("project_locked")
        ));
    }

    // ...but never live switching.
    admin.send(&command(
        "cut-locked",
        "cut-locked-key",
        CommandPayload::Cut,
    ));
    assert_eq!(accepted_revision(&mut admin, "cut-locked"), 5);
    durable_event_at(&mut admin, 5);

    admin.send(&command(
        "unlock",
        "unlock-key",
        CommandPayload::SetEditLock {
            scope: EditLockScope::Project,
            locked: false,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "unlock"), 6);
    durable_event_at(&mut admin, 6);
    admin.send(&command(
        "rename-unlocked",
        "rename-unlocked-key",
        CommandPayload::RenameInput {
            input: input(2),
            name: "Slides".into(),
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "rename-unlocked"), 7);
    drop(admin);

    let settled = snapshot_of(&daemon, Role::Viewer);
    assert!(!settled.edit_locks.project);
    assert_eq!(input_name(&settled, 1), "Camera Left");
    assert_eq!(input_name(&settled, 2), "Slides");
    assert_eq!(settled.edit_history.next_undo, Some(7));
    daemon.stop();

    // Journal recovery replays the undo and redo as the edits they resolved
    // to; session history itself starts empty after restart.
    let daemon = Daemon::start(&project_path);
    let recovered = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(input_name(&recovered, 1), "Camera Left");
    assert_eq!(input_name(&recovered, 2), "Slides");
    assert_eq!(recovered.edit_history, EditHistoryStatus::EMPTY);
    assert!(!recovered.edit_locks.project);
    daemon.wait_success();
}

/// Protocol 2.23 live input add and remove, end to end through the daemon:
/// an added solid input is announced, gets an audio strip, renders in the
/// Preview monitor tap and can be cut to Program; removing it is refused
/// while it is on Program and accepted once it is off air, and the
/// resulting catalogue (including a second, still present bars input)
/// survives a kill before any checkpoint, journal replay and the clean
/// checkpoint into project.json with its kind.
#[test]
#[allow(clippy::too_many_lines)]
fn live_input_add_and_remove_round_trip_through_kill_and_recovery() {
    use fm_protocol::{LiveInputSource, MonitorFrameAssembler, MonitorImage, MonitorTap};

    fn input_ids(snapshot: &fm_protocol::SnapshotMessage) -> Vec<WireInputId> {
        snapshot.inputs.iter().map(|status| status.input).collect()
    }
    fn strip_ids(snapshot: &fm_protocol::SnapshotMessage) -> Vec<WireInputId> {
        snapshot
            .input_audio_strips
            .iter()
            .map(|strip| strip.input)
            .collect()
    }

    let directory = TestDirectory::new("live-input-catalogue");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let store = ProjectStore::new(&project_path).unwrap();
    let daemon = Daemon::start_without_once(&project_path);

    let mut admin = daemon.connect();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();

    admin.send(&command(
        "add-guest",
        "add-guest-key",
        CommandPayload::AddInput {
            input: input(3),
            name: "Guest".into(),
            source: LiveInputSource::Solid {
                red: 12,
                green: 34,
                blue: 56,
                alpha: 255,
            },
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "add-guest"), 1);
    let added = durable_event_at(&mut admin, 1);
    assert!(matches!(
        added.payload,
        EventPayload::InputAdded { input: id, ref name, network_stream: None, capture: None, system_audio: None, still: None, screen_capture: None } if id == input(3) && name == "Guest"
    ));
    let with_guest = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(input_ids(&with_guest), vec![input(1), input(2), input(3)]);
    assert_eq!(input_name(&with_guest, 3), "Guest");
    assert_eq!(strip_ids(&with_guest), vec![input(1), input(2), input(3)]);

    // A duplicate id is refused without advancing the revision.
    admin.send(&command(
        "add-duplicate",
        "add-duplicate-key",
        CommandPayload::AddInput {
            input: input(3),
            name: "Other".into(),
            source: LiveInputSource::Bars,
        },
    ));
    assert!(matches!(
        admin.next_result(),
        CommandResult::Rejected { fields, current_revision: 1, .. }
            if fields.first().map(|field| field.code.as_str()) == Some("duplicate_input")
    ));

    // A Studio peer watches the monitor taps.
    let mut studio = daemon.connect();
    studio
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    studio.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Viewer,
        resume_cursor: None,
    }));
    assert!(matches!(
        studio.receive(),
        WireMessage::HandshakeResponse(_)
    ));
    studio.receive_snapshot();

    // The new input renders in the Preview tap once it is selected.
    admin.send(&command(
        "preview-guest",
        "preview-guest-key",
        CommandPayload::SelectPreview { input: input(3) },
    ));
    assert_eq!(accepted_revision(&mut admin, "preview-guest"), 2);
    let mut assemblers = [MonitorFrameAssembler::new(), MonitorFrameAssembler::new()];
    let mut assemble = |message: WireMessage| -> Option<MonitorImage> {
        let WireMessage::MonitorFrame(part) = message else {
            return None;
        };
        assemblers[part.tap.index()].push(&part).unwrap()
    };
    let guest_preview = receive_within(
        &mut studio,
        Duration::from_secs(5),
        "Preview frame of the added input",
        |message| {
            assemble(message)
                .filter(|image| image.tap == MonitorTap::Preview && image.input == input(3))
        },
    );
    assert!(
        guest_preview
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [12, 34, 56, 255])
    );

    admin.send(&command("cut-guest", "cut-guest-key", CommandPayload::Cut));
    assert_eq!(accepted_revision(&mut admin, "cut-guest"), 3);
    let guest_program = receive_within(
        &mut studio,
        Duration::from_secs(5),
        "Program frame of the added input",
        |message| {
            assemble(message)
                .filter(|image| image.tap == MonitorTap::Program && image.input == input(3))
        },
    );
    assert_eq!(&guest_program.rgba[..4], &[12, 34, 56, 255]);
    drop(studio);

    // On Program, removal is refused with the stable reason.
    admin.send(&command(
        "remove-on-air",
        "remove-on-air-key",
        CommandPayload::RemoveInput { input: input(3) },
    ));
    match admin.next_result() {
        CommandResult::Rejected {
            fields,
            current_revision,
            message,
            ..
        } => {
            assert_eq!(current_revision, 3);
            assert_eq!(
                fields.first().map(|field| field.code.as_str()),
                Some("input_in_use")
            );
            assert!(message.contains("on Program"), "{message}");
        }
        other @ CommandResult::Accepted { .. } => {
            panic!("expected the on-air removal to be refused, got {other:?}")
        }
    }

    // Cut away (Guest moves to Preview), move Preview off it, then remove.
    admin.send(&command("cut-away", "cut-away-key", CommandPayload::Cut));
    assert_eq!(accepted_revision(&mut admin, "cut-away"), 4);
    admin.send(&command(
        "preview-away",
        "preview-away-key",
        CommandPayload::SelectPreview { input: input(2) },
    ));
    assert_eq!(accepted_revision(&mut admin, "preview-away"), 5);
    admin.send(&command(
        "remove-guest",
        "remove-guest-key",
        CommandPayload::RemoveInput { input: input(3) },
    ));
    assert_eq!(accepted_revision(&mut admin, "remove-guest"), 6);
    let removed = durable_event_at(&mut admin, 6);
    assert!(matches!(
        removed.payload,
        EventPayload::InputRemoved { input: id } if id == input(3)
    ));

    // A second, bars input stays in the catalogue across the kill.
    admin.send(&command(
        "add-bars",
        "add-bars-key",
        CommandPayload::AddInput {
            input: input(4),
            name: "Bars".into(),
            source: LiveInputSource::Bars,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "add-bars"), 7);
    durable_event_at(&mut admin, 7);
    let settled = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(input_ids(&settled), vec![input(1), input(2), input(4)]);
    assert_eq!(strip_ids(&settled), vec![input(1), input(2), input(4)]);
    drop(admin);
    daemon.stop();

    // The catalogue changes exist only as journal batches at this instant.
    let crashed = store.load().unwrap();
    assert_eq!(crashed.position().revision, 0);
    assert_eq!(crashed.project().inputs().len(), 2);
    assert_eq!(store.scan_journal().unwrap().batches().len(), 7);

    // Journal replay restores the catalogue, strips and routing.
    let daemon = Daemon::start(&project_path);
    let recovered = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(recovered.revision, 7);
    assert_eq!(input_ids(&recovered), vec![input(1), input(2), input(4)]);
    assert_eq!(input_name(&recovered, 4), "Bars");
    assert_eq!(strip_ids(&recovered), vec![input(1), input(2), input(4)]);
    assert_eq!(recovered.desired_program, input(1));
    assert_eq!(recovered.desired_preview, input(2));
    daemon.wait_success();

    // The clean shutdown checkpointed the catalogue with the added kind.
    let checkpointed = store.load().unwrap();
    assert_eq!(checkpointed.position().revision, 7);
    assert_eq!(store.scan_journal().unwrap().batches(), []);
    let inputs = checkpointed.project().inputs();
    assert_eq!(
        inputs.iter().map(|input| input.id).collect::<Vec<_>>(),
        vec![domain_input(1), domain_input(2), domain_input(4)]
    );
    assert_eq!(
        inputs[2].kind,
        InputKind::Simulated(SimulatedInput::new(
            SimulatedVideo::Bars,
            SimulatedAudio::Silence,
        ))
    );
}

/// Asserts that `payload` is refused with the stable edit-lock `code` at
/// `revision` without advancing it.
fn assert_lock_refusal(
    client: &mut Client,
    id: &str,
    payload: CommandPayload,
    code: &str,
    revision: u64,
) {
    client.send(&command(id, &format!("{id}-key"), payload));
    match client.next_result() {
        CommandResult::Rejected {
            fields,
            current_revision,
            ..
        } => {
            assert_eq!(current_revision, revision, "{id} moved the revision");
            assert_eq!(
                fields.first().map(|field| field.code.as_str()),
                Some(code),
                "{id} was refused for the wrong reason"
            );
        }
        other @ CommandResult::Accepted { .. } => {
            panic!("expected {id} to be refused as {code}, got {other:?}")
        }
    }
}

/// The edit padlock is project state: a project lock and an input lock
/// survive a kill before any checkpoint (journal replay), then a clean
/// checkpoint (manifest restore), and keep refusing edits until released.
#[test]
#[allow(clippy::too_many_lines)]
fn edit_locks_survive_kill_recovery_and_checkpoint_restore() {
    use fm_protocol::{EditLockScope, EditLockStatus};

    fn rename(name: &str) -> CommandPayload {
        CommandPayload::RenameInput {
            input: input(1),
            name: name.into(),
        }
    }

    let directory = TestDirectory::new("edit-locks-durable");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let store = ProjectStore::new(&project_path).unwrap();
    let both_locked = EditLockStatus {
        project: true,
        inputs: vec![input(1)],
    };

    // Engage both padlocks, then kill the daemon before any checkpoint.
    let daemon = Daemon::start_without_once(&project_path);
    let mut admin = daemon.connect();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    for (id, scope) in [
        ("lock-project", EditLockScope::Project),
        ("lock-input", EditLockScope::Input(input(1))),
    ] {
        admin.send(&command(
            id,
            &format!("{id}-key"),
            CommandPayload::SetEditLock {
                scope,
                locked: true,
            },
        ));
        accepted_revision(&mut admin, id);
    }
    assert_eq!(snapshot_of(&daemon, Role::Viewer).edit_locks, both_locked);
    drop(admin);
    daemon.stop();

    // The locks exist only as journal batches at this instant.
    let crashed = store.load().unwrap();
    assert_eq!(crashed.position().revision, 0);
    assert!(!crashed.project().project_locked());
    assert!(crashed.project().locked_inputs().is_empty());
    assert_eq!(store.scan_journal().unwrap().batches().len(), 2);

    // Journal replay restores both locks, and they still refuse edits.
    let daemon = Daemon::start(&project_path);
    let mut admin = daemon.connect();
    assert_eq!(admin.handshake_as(Role::Admin, None).current_revision, 2);
    let replayed = admin.receive_snapshot();
    assert_eq!(replayed.edit_locks, both_locked);
    assert_lock_refusal(
        &mut admin,
        "rename-replayed",
        rename("Refused"),
        "project_locked",
        2,
    );
    drop(admin);
    daemon.wait_success();

    // The clean shutdown checkpointed the locks into project.json.
    let checkpointed = store.load().unwrap();
    assert_eq!(checkpointed.position().revision, 2);
    assert!(checkpointed.project().project_locked());
    assert_eq!(
        checkpointed
            .project()
            .locked_inputs()
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![domain_input(1)]
    );
    assert_eq!(store.scan_journal().unwrap().batches(), []);
    let manifest = std::fs::read_to_string(store.manifest_path()).unwrap();
    assert!(manifest.contains(&format!(
        "\"edit_locks\": {{\"project\": true, \"inputs\": [{}]}}",
        domain_input(1)
    )));

    // Restoring from that checkpoint alone yields the identical lock state.
    let daemon = Daemon::start_without_once(&project_path);
    let restored = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(restored.edit_locks, replayed.edit_locks);
    let mut admin = daemon.connect();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    assert_lock_refusal(
        &mut admin,
        "rename-restored",
        rename("Refused"),
        "project_locked",
        2,
    );

    // Releasing the project lock leaves the input lock in force.
    admin.send(&command(
        "unlock-project",
        "unlock-project-key",
        CommandPayload::SetEditLock {
            scope: EditLockScope::Project,
            locked: false,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "unlock-project"), 3);
    assert_lock_refusal(
        &mut admin,
        "rename-input-locked",
        rename("Refused"),
        "input_locked",
        3,
    );
    admin.send(&command(
        "unlock-input",
        "unlock-input-key",
        CommandPayload::SetEditLock {
            scope: EditLockScope::Input(input(1)),
            locked: false,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "unlock-input"), 4);
    admin.send(&command(
        "rename-unlocked",
        "rename-unlocked-key",
        rename("Camera"),
    ));
    assert_eq!(accepted_revision(&mut admin, "rename-unlocked"), 5);
    drop(admin);
    daemon.stop();

    // The releases replay too: the recovered show is unlocked and renamed.
    let daemon = Daemon::start(&project_path);
    let mut viewer = daemon.connect();
    assert_eq!(viewer.handshake_as(Role::Viewer, None).current_revision, 5);
    let released = viewer.receive_snapshot();
    assert_eq!(
        released.edit_locks,
        EditLockStatus {
            project: false,
            inputs: Vec::new(),
        }
    );
    assert_eq!(input_name(&released, 1), "Camera");
    drop(viewer);
    daemon.wait_success();
    let settled = store.load().unwrap();
    assert!(!settled.project().project_locked());
    assert!(settled.project().locked_inputs().is_empty());
}

/// A raw heartbeat for `server` whose cursor is at `revision`.
fn heartbeat_at(server: &ServerIdentity, sequence: u64, revision: u64) -> WireMessage {
    WireMessage::Heartbeat(HeartbeatMessage {
        server: server.clone(),
        sequence,
        sent_at_ms: sequence,
        last_applied: Some(ResumeCursor {
            server: server.clone(),
            revision,
        }),
    })
}

/// A Studio peer that completes its handshake and then never touches its
/// socket again must not delay or disconnect another peer. Monitor frames and
/// live events pile up for it. The admin peer keeps getting heartbeat
/// acknowledgements and command results within a bounded time, for longer
/// than the 15 s session heartbeat timeout, while only the stalled peer is
/// closed (by its own heartbeat timeout). A full kernel buffer on the stalled
/// side is covered by the session loop's unit tests, because loopback
/// buffers here grow to tens of megabytes.
#[test]
#[allow(clippy::too_many_lines)]
fn a_non_reading_studio_peer_never_stalls_another_peer() {
    const ROUND_TRIP_LIMIT: Duration = Duration::from_secs(2);
    // Past the stalled peer's 15 s heartbeat timeout and its close.
    const OBSERVATION: Duration = Duration::from_millis(16_500);

    let directory = TestDirectory::new("non-reading-studio-peer");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut studio = daemon.connect();
    studio
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    studio.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Operator,
        resume_cursor: None,
    }));
    let WireMessage::HandshakeResponse(response) = studio.receive() else {
        panic!("expected studio handshake response");
    };
    assert!(matches!(
        response.outcome,
        HandshakeOutcome::Snapshot { .. }
    ));
    let server = response.server.clone();
    studio.receive_snapshot();
    // From here on the Studio peer neither reads nor writes.

    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(ROUND_TRIP_LIMIT))
        .unwrap();
    let handshake = admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    assert_eq!(handshake.engine.engine_id, server.engine_id);

    let mut sequence = 0_u64;
    let mut revision = handshake.current_revision;
    let mut heartbeat = |admin: &mut Client, revision: u64| -> Duration {
        sequence += 1;
        let sent = Instant::now();
        admin.send(&heartbeat_at(&server, sequence, revision));
        let acknowledged = receive_within(
            admin,
            ROUND_TRIP_LIMIT,
            "admin heartbeat acknowledgement",
            |message| match message {
                WireMessage::HeartbeatAcknowledgement(ack) => Some(ack.heartbeat_sequence),
                _ => None,
            },
        );
        assert_eq!(acknowledged, sequence);
        sent.elapsed()
    };

    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut cuts = 0_u32;
    while started.elapsed() < OBSERVATION {
        slowest = slowest.max(heartbeat(&mut admin, revision));
        // Each Cut also publishes events (and new monitor frames) for the
        // stalled peer.
        cuts += 1;
        let id = format!("admin-cut-{cuts}");
        let sent = Instant::now();
        admin.send(&command(&id, &format!("{id}-key"), CommandPayload::Cut));
        revision = receive_within(
            &mut admin,
            ROUND_TRIP_LIMIT,
            "admin command result",
            |message| match message {
                WireMessage::CommandResult(CommandResult::Accepted {
                    id: result_id,
                    revision,
                    ..
                }) if result_id == id => Some(revision),
                WireMessage::CommandResult(other) => {
                    panic!("admin command was not accepted: {other:?}")
                }
                _ => None,
            },
        );
        slowest = slowest.max(sent.elapsed());
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(
        slowest < ROUND_TRIP_LIMIT,
        "the admin peer waited {slowest:?} for an answer"
    );
    assert_eq!(revision, handshake.current_revision + u64::from(cuts));

    // The stalled peer was closed on its own: what the daemon had buffered
    // for it drains and then the stream ends.
    let mut sink = [0_u8; 8 * 1024];
    loop {
        match studio.reader.read(&mut sink) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(error) => panic!("the stalled studio peer was never closed: {error}"),
        }
    }

    // The admin peer is still served after the stalled peer is gone.
    assert!(heartbeat(&mut admin, revision) < ROUND_TRIP_LIMIT);

    drop(admin);
    drop(studio);
    daemon.stop();
}

/// Reads the snapshot and the `title_state` records that complete it.
fn title_sync(
    client: &mut Client,
) -> (
    fm_protocol::SnapshotMessage,
    Vec<fm_protocol::TitleStateMessage>,
) {
    let snapshot = client.receive_snapshot();
    let states = snapshot
        .titles
        .iter()
        .map(|_| match client.receive() {
            WireMessage::TitleState(state) => state,
            other => panic!("expected title_state right after the snapshot, got {other:?}"),
        })
        .collect();
    (snapshot, states)
}

/// Joins as a viewer and reads the snapshot with the `playlist_state` it
/// announces.
fn playlist_sync(
    daemon: &Daemon,
) -> (
    fm_protocol::SnapshotMessage,
    fm_protocol::PlaylistStateMessage,
) {
    let mut client = daemon.connect();
    client.handshake_as(Role::Viewer, None);
    let (snapshot, _) = title_sync(&mut client);
    assert!(
        snapshot.playlist_follows,
        "the snapshot announces no playlist"
    );
    let WireMessage::PlaylistState(state) = client.receive() else {
        panic!("expected playlist_state right after the snapshot");
    };
    (snapshot, state)
}

fn title_color(red: u8, green: u8, blue: u8) -> Vec<fm_protocol::TitleFieldUpdate> {
    vec![fm_protocol::TitleFieldUpdate {
        field: fm_protocol::WireTitleFieldId::new(NonZeroU128::new(1).unwrap()),
        value: fm_protocol::TitleFieldValue::Color {
            red,
            green,
            blue,
            alpha: 255,
        },
    }]
}

fn assert_title_state(
    state: &fm_protocol::TitleStateMessage,
    revision: u64,
    field_revision: u64,
    bar_revision: u64,
    color: (u8, u8, u8),
) {
    // The title rests on Preview (GX-001): once the engine has realized a
    // frame, its timeline runs there from the frame it last returned to
    // Preview and its bus pose holds (the template has no In phase); before
    // that it is not yet shown.
    let (phase, timeline) = match state.timeline {
        None => (fm_protocol::TitlePhase::Idle, None),
        Some(timeline) => {
            assert_eq!(timeline.shown, fm_protocol::TitleShownOn::Preview);
            (fm_protocol::TitlePhase::Hold, Some(timeline))
        }
    };
    assert_eq!(
        state,
        &fm_protocol::TitleStateMessage {
            revision,
            input: input(4),
            name: "Process title".into(),
            field_revision,
            phase,
            phase_frame: 0,
            phase_frames: 0,
            timeline,
            fields: vec![fm_protocol::TitleFieldStatus {
                field: fm_protocol::WireTitleFieldId::new(NonZeroU128::new(1).unwrap()),
                name: "Bar".into(),
                value: fm_protocol::TitleFieldValue::Color {
                    red: color.0,
                    green: color.1,
                    blue: color.2,
                    alpha: 255,
                },
                exposed: true,
                revision: bar_revision,
            }],
        }
    );
}

fn permission_denied(client: &mut Client, id: &str, payload: CommandPayload) {
    client.send(&command(id, &format!("{id}-key"), payload));
    assert!(
        matches!(
            client.next_result(),
            CommandResult::Rejected { ref code, .. } if code == "permission_denied"
        ),
        "{id} must be refused for this role"
    );
}

/// GX-005, Protocol 2.183: the daemon's per-title row cursor loads rows,
/// navigates with wrap, selects by exact key, stages the selected row, and
/// binds it onto the title template while refusing a role that may not edit
/// fields.
#[test]
#[allow(clippy::too_many_lines)] // load, navigate, select, stage, bind, and refusal
fn title_row_cursor_navigates_selects_stages_and_binds_through_the_daemon() {
    use fm_protocol::{
        TitlePreviewBoundValue, TitlePreviewChange, TitlePreviewPolicy, TitlePreviewStateRequest,
        TitlePreviewStateResponse, TitleRowCursorEdge, TitleRowCursorNavigation,
        TitleRowCursorOperation, TitleRowCursorRequest, TitleRowValue,
    };

    let directory = TestDirectory::new("title-row-cursor");
    let project_path = directory.project_path();
    create_title_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut graphics = daemon.connect();
    graphics.handshake_as(Role::Graphics, None);
    let _ = title_sync(&mut graphics);

    let mut next_id = 0_u64;
    let mut cursor = |client: &mut Client, operation: TitleRowCursorOperation| {
        next_id += 1;
        let request_id = format!("cursor-{next_id}");
        client.send(&WireMessage::TitleRowCursorRequest(TitleRowCursorRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.clone(),
            input: input(4),
            operation,
        }));
        loop {
            if let WireMessage::TitleRowCursorResponse(response) = client.receive()
                && response.request_id == request_id
            {
                return response;
            }
        }
    };
    let row = |value: &str| {
        vec![TitleRowValue {
            field: "Bar".into(),
            value: value.into(),
        }]
    };

    let loaded = cursor(
        &mut graphics,
        TitleRowCursorOperation::Load {
            rows: vec![row("#112233"), row("#445566"), row("#778899")],
            edge: TitleRowCursorEdge::Wrap,
        },
    );
    assert!(loaded.loaded);
    assert_eq!(loaded.rows, 3);
    assert_eq!(loaded.selected, None);
    assert!(loaded.row.is_empty());
    assert!(loaded.error.is_none(), "{loaded:?}");

    let last = cursor(
        &mut graphics,
        TitleRowCursorOperation::Navigate {
            navigation: TitleRowCursorNavigation::Last,
        },
    );
    assert_eq!(last.selected, Some(2));
    assert_eq!(last.row, row("#778899"));
    let next = cursor(
        &mut graphics,
        TitleRowCursorOperation::Navigate {
            navigation: TitleRowCursorNavigation::Next,
        },
    );
    assert_eq!(next.selected, Some(0));
    assert_eq!(next.row, row("#112233"));

    let selected = cursor(
        &mut graphics,
        TitleRowCursorOperation::SelectWhere {
            key: "Bar".into(),
            value: "#445566".into(),
        },
    );
    assert_eq!(selected.selected, Some(1));
    assert_eq!(selected.row, row("#445566"));
    let missing = cursor(
        &mut graphics,
        TitleRowCursorOperation::SelectWhere {
            key: "Bar".into(),
            value: "#000000".into(),
        },
    );
    assert_eq!(missing.selected, Some(1));
    assert_eq!(missing.error.as_deref(), Some("no row matched"));

    let staged = cursor(
        &mut graphics,
        TitleRowCursorOperation::Stage {
            policy: TitlePreviewPolicy::RequireComplete,
        },
    );
    assert!(staged.error.is_none(), "{staged:?}");
    assert_eq!(staged.selected, Some(1));
    let _ = durable_event_at(&mut graphics, 1);

    graphics.send(&WireMessage::TitlePreviewStateRequest(
        TitlePreviewStateRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: "preview-state".into(),
            input: input(4),
        },
    ));
    let state: TitlePreviewStateResponse = loop {
        if let WireMessage::TitlePreviewStateResponse(response) = graphics.receive() {
            break response;
        }
    };
    assert_eq!(state.policy, TitlePreviewPolicy::RequireComplete);
    assert_eq!(
        state.staged.as_ref().map(|staged| staged.changes.clone()),
        Some(vec![TitlePreviewChange::Added {
            field: "Bar".into(),
            value: TitlePreviewBoundValue::Color {
                red: 0x44,
                green: 0x55,
                blue: 0x66,
                alpha: 255,
            },
        }])
    );

    let bound = cursor(
        &mut graphics,
        TitleRowCursorOperation::Bind {
            base_revision: 3,
            require: fm_protocol::TitleAirRequirement::OffAir,
            keep_live: false,
        },
    );
    assert!(bound.error.is_none(), "{bound:?}");
    let changed = durable_event_at(&mut graphics, 2);
    assert!(matches!(
        changed.payload,
        EventPayload::TitleChanged {
            input: id,
            field_revision: 4,
            ref fields,
            ..
        } if id == input(4)
            && *fields == title_color(0x44, 0x55, 0x66)
    ));

    // A Viewer may read the cursor state but cannot change it or bind its
    // row: the request needs EditProject and is refused for its role.
    let mut viewer = daemon.connect();
    viewer.handshake_as(Role::Viewer, None);
    let _ = title_sync(&mut viewer);
    next_id += 1;
    let refused_id = format!("cursor-{next_id}");
    viewer.send(&WireMessage::TitleRowCursorRequest(TitleRowCursorRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: refused_id.clone(),
        input: input(4),
        operation: TitleRowCursorOperation::Bind {
            base_revision: 4,
            require: fm_protocol::TitleAirRequirement::OffAir,
            keep_live: false,
        },
    }));
    let refusal = loop {
        if let WireMessage::Error(error) = viewer.receive()
            && error.request_id.as_deref() == Some(refused_id.as_str())
        {
            break error;
        }
    };
    assert_eq!(refusal.error.code, "permission_denied", "{refusal:?}");

    next_id += 1;
    let status_id = format!("cursor-{next_id}");
    viewer.send(&WireMessage::TitleRowCursorRequest(TitleRowCursorRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: status_id.clone(),
        input: input(4),
        operation: TitleRowCursorOperation::Status,
    }));
    let status = loop {
        if let WireMessage::TitleRowCursorResponse(response) = viewer.receive()
            && response.request_id == status_id
        {
            break response;
        }
    };
    assert_eq!(status.rows, 3);
    assert_eq!(status.selected, Some(1));
    assert_eq!(status.row, row("#445566"));
    drop(graphics);
    drop(viewer);
    daemon.stop();
    let sidecar = std::fs::read_to_string(project_path.join("title-row-cursors.v1")).unwrap();
    assert!(sidecar.starts_with("version=1\n"), "{sidecar}");
    assert!(sidecar.contains("\twrap\t1\t"), "{sidecar}");
    // Journal recovery reconstructs the title still carrying the Graphics
    // row, not the Viewer's refused one; the sidecar restores the loaded row
    // cursor and its selection across the restart.
    let recovered_daemon = Daemon::start_without_once(&project_path);
    let mut recovered = recovered_daemon.connect();
    recovered.handshake_as(Role::Viewer, None);
    let (_, recovered_states) = title_sync(&mut recovered);
    assert_eq!(recovered_states[0].field_revision, 4);
    assert_eq!(
        recovered_states[0].fields[0].value,
        fm_protocol::TitleFieldValue::Color {
            red: 0x44,
            green: 0x55,
            blue: 0x66,
            alpha: 255,
        }
    );
    recovered.send(&WireMessage::TitleRowCursorRequest(TitleRowCursorRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "cursor-restored".into(),
        input: input(4),
        operation: TitleRowCursorOperation::Status,
    }));
    let restored = loop {
        if let WireMessage::TitleRowCursorResponse(response) = recovered.receive()
            && response.request_id == "cursor-restored"
        {
            break response;
        }
    };
    assert!(restored.loaded);
    assert_eq!(restored.edge, TitleRowCursorEdge::Wrap);
    assert_eq!(restored.rows, 3);
    assert_eq!(restored.selected, Some(1));
    assert_eq!(restored.row, row("#445566"));
    assert!(restored.error.is_none(), "{restored:?}");
    drop(recovered);
    recovered_daemon.stop();
}

/// SW-011, Protocol 2.184: the daemon renders a persisted multiview slot
/// from the live realized show through `multiview_frame_request`, reflects a
/// live Cut, rasterizes enabled overlays, and refuses an unconfigured slot.
#[test]
#[allow(clippy::too_many_lines)] // configure, live cut, overlays, and refusal in one contract
fn live_multiview_frame_request_routes_realized_show_and_overlays() {
    use fm_protocol::{
        MultiviewFrameAssembler, MultiviewFrameImage, MultiviewFrameRequest, MultiviewOperation,
        MultiviewRequest, WireMultiviewConfidence, WireMultiviewDefinition, WireMultiviewOverlays,
        WireMultiviewSource,
    };

    let directory = TestDirectory::new("live-multiview");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut graphics = daemon.connect();
    graphics
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    graphics.handshake_as(Role::Admin, None);

    let definition = |overlays: WireMultiviewOverlays| {
        let sources = vec![
            WireMultiviewSource::Program,
            WireMultiviewSource::Input(input(3)),
        ];
        let audio_meters = if overlays.meters {
            sources.clone()
        } else {
            Vec::new()
        };
        WireMultiviewDefinition {
            name: "Live".into(),
            columns: 2,
            rows: 1,
            sources,
            confidence: WireMultiviewConfidence::None,
            confidence_display: fm_protocol::WireMultiviewConfidenceDisplay::Inline,
            overlays,
            audio_meters,
        }
    };
    let configure = |client: &mut Client, request_id: &str, overlays| {
        client.send(&WireMessage::MultiviewRequest(MultiviewRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.into(),
            operation: MultiviewOperation::Set {
                slot: 1,
                definition: definition(overlays),
            },
        }));
        loop {
            if let WireMessage::MultiviewResponse(response) = client.receive()
                && response.request_id == request_id
            {
                break response;
            }
        }
    };
    let response = configure(&mut graphics, "live-mv-set", WireMultiviewOverlays::NONE);
    assert!(response.error.is_none(), "{response:?}");
    assert_eq!(response.slots.len(), 1);

    let request_frame = |client: &mut Client,
                         request_id: &str,
                         slot: u8,
                         width: u16,
                         height: u16|
     -> MultiviewFrameImage {
        client.send(&WireMessage::MultiviewFrameRequest(MultiviewFrameRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.into(),
            slot,
            view: fm_protocol::WireMultiviewView::Multiview,
            width,
            height,
        }));
        let mut assembler = MultiviewFrameAssembler::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match client.receive() {
                WireMessage::MultiviewFrame(part) if part.request_id == request_id => {
                    if let Some(image) = assembler.push(&part).expect("valid frame part") {
                        return image;
                    }
                }
                WireMessage::Error(error) if error.request_id.as_deref() == Some(request_id) => {
                    panic!("multiview frame refused: {:?}", error.error);
                }
                _ => {}
            }
        }
        panic!("timed out waiting for multiview frame {request_id}");
    };
    let pixel = |image: &MultiviewFrameImage, x: u32, y: u32| -> [u8; 4] {
        let start = usize::try_from((y * u32::from(image.width) + x) * 4).unwrap();
        let slice = &image.rgba[start..start + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    };

    let first = request_frame(&mut graphics, "live-mv-1", 1, 64, 36);
    assert_eq!((first.slot, first.width, first.height), (1, 64, 36));
    assert_eq!(pixel(&first, 10, 20), [12, 34, 56, 255]);
    assert_eq!(pixel(&first, 48, 20), [210, 90, 30, 255]);

    // A live Preview selection and Cut change the Program cell's source.
    graphics.send(&command(
        "live-preview",
        "live-preview-key",
        CommandPayload::SelectPreview { input: input(3) },
    ));
    assert!(matches!(
        graphics.next_result(),
        CommandResult::Accepted { .. }
    ));
    graphics.send(&command("live-cut", "live-cut-key", CommandPayload::Cut));
    assert!(matches!(
        graphics.next_result(),
        CommandResult::Accepted { .. }
    ));
    let cut = request_frame(&mut graphics, "live-mv-cut", 1, 64, 36);
    assert_eq!(pixel(&cut, 10, 20), [210, 90, 30, 255]);
    assert_eq!(pixel(&cut, 48, 20), [210, 90, 30, 255]);

    // Enabled overlays draw the realized tally border, white labels/clock,
    // and stereo meters over the live cells.
    let response = configure(
        &mut graphics,
        "live-mv-overlays",
        WireMultiviewOverlays {
            labels: true,
            tally: true,
            clocks: true,
            meters: true,
        },
    );
    assert!(response.error.is_none(), "{response:?}");
    let overlaid = request_frame(&mut graphics, "live-mv-overlay", 1, 128, 72);
    assert_eq!(pixel(&overlaid, 0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&overlaid, 54, 31), [0, 220, 0, 255]);
    let white = overlaid
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| **pixel == [255, 255, 255, 255])
        .count();
    assert!(white > 0, "enabled labels and clock draw white text");

    // An unconfigured slot is refused with a structured error.
    graphics.send(&WireMessage::MultiviewFrameRequest(MultiviewFrameRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "live-mv-missing".into(),
        slot: 2,
        view: fm_protocol::WireMultiviewView::Multiview,
        width: 64,
        height: 36,
    }));
    let refusal = receive_within(
        &mut graphics,
        Duration::from_secs(5),
        "unconfigured multiview refusal",
        |message| match message {
            WireMessage::Error(error) if error.request_id.as_deref() == Some("live-mv-missing") => {
                Some(error)
            }
            _ => None,
        },
    );
    assert_eq!(refusal.error.code, "not_found", "{refusal:?}");

    // A Viewer may read the live multiview output (ViewStatus).
    let mut viewer = daemon.connect();
    viewer
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    viewer.handshake_as(Role::Viewer, None);
    let viewer_frame = request_frame(&mut viewer, "live-mv-viewer", 1, 64, 36);
    assert_eq!((viewer_frame.width, viewer_frame.height), (64, 36));
    drop(viewer);
    drop(graphics);
    daemon.stop();
}

/// SW-011, Protocol 2.185: a multiview click hit-tests the rendered cell,
/// dispatches `SelectPreview` as the peer, honors confidence views, and splits
/// edit, preview, and read authority across roles.
#[test]
#[allow(clippy::too_many_lines)] // configure slots, click cells, and check refusals
fn live_multiview_preview_click_selects_preview_cell_and_checks_authority() {
    use fm_protocol::{
        ErrorMessage, MultiviewFrameAssembler, MultiviewFrameImage, MultiviewFrameRequest,
        MultiviewOperation, MultiviewRequest, MultiviewResponse, WireMultiviewConfidence,
        WireMultiviewDefinition, WireMultiviewOverlays, WireMultiviewSource,
    };

    let directory = TestDirectory::new("multiview-preview");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);

    let exchange = |client: &mut Client,
                    operation: MultiviewOperation,
                    request_id: &str|
     -> Result<MultiviewResponse, ErrorMessage> {
        client.send(&WireMessage::MultiviewRequest(MultiviewRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.into(),
            operation,
        }));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match client.receive() {
                WireMessage::MultiviewResponse(response) if response.request_id == request_id => {
                    return Ok(response);
                }
                WireMessage::Error(error) if error.request_id.as_deref() == Some(request_id) => {
                    return Err(error);
                }
                _ => {}
            }
        }
        panic!("timed out waiting for multiview answer {request_id}");
    };
    let configure = |client: &mut Client,
                     slot: u8,
                     columns: u8,
                     rows: u8,
                     sources: Vec<WireMultiviewSource>,
                     confidence: WireMultiviewConfidence,
                     request_id: &str| {
        exchange(
            client,
            MultiviewOperation::Set {
                slot,
                definition: WireMultiviewDefinition {
                    name: format!("Slot {slot}"),
                    columns,
                    rows,
                    sources,
                    confidence,
                    confidence_display: fm_protocol::WireMultiviewConfidenceDisplay::Inline,
                    overlays: WireMultiviewOverlays::NONE,
                    audio_meters: Vec::new(),
                },
            },
            request_id,
        )
        .unwrap_or_else(|error| panic!("configure failed: {error:?}"))
    };
    let click = |client: &mut Client,
                 slot: u8,
                 x: u16,
                 y: u16,
                 width: u16,
                 height: u16,
                 request_id: &str| {
        exchange(
            client,
            MultiviewOperation::Preview {
                slot,
                view: fm_protocol::WireMultiviewView::Multiview,
                x,
                y,
                width,
                height,
            },
            request_id,
        )
    };
    let request_frame = |client: &mut Client,
                         request_id: &str,
                         slot: u8,
                         width: u16,
                         height: u16|
     -> MultiviewFrameImage {
        client.send(&WireMessage::MultiviewFrameRequest(MultiviewFrameRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.into(),
            slot,
            view: fm_protocol::WireMultiviewView::Multiview,
            width,
            height,
        }));
        let mut assembler = MultiviewFrameAssembler::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match client.receive() {
                WireMessage::MultiviewFrame(part) if part.request_id == request_id => {
                    if let Some(image) = assembler.push(&part).expect("valid frame part") {
                        return image;
                    }
                }
                WireMessage::Error(error) if error.request_id.as_deref() == Some(request_id) => {
                    panic!("multiview frame refused: {:?}", error.error);
                }
                _ => {}
            }
        }
        panic!("timed out waiting for multiview frame {request_id}");
    };
    let pixel = |image: &MultiviewFrameImage, x: u32, y: u32| -> [u8; 4] {
        let start = usize::try_from((y * u32::from(image.width) + x) * 4).unwrap();
        let slice = &image.rgba[start..start + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    };

    configure(
        &mut admin,
        1,
        2,
        1,
        vec![
            WireMultiviewSource::Program,
            WireMultiviewSource::Input(input(3)),
        ],
        WireMultiviewConfidence::None,
        "mvp-set-1",
    );
    configure(
        &mut admin,
        2,
        1,
        1,
        vec![WireMultiviewSource::Preview],
        WireMultiviewConfidence::None,
        "mvp-set-2",
    );

    // Clicking the right Input cell selects it on Preview; slot 2 shows the
    // realized Preview picture change.
    let selected = click(&mut admin, 1, 48, 20, 64, 36, "mvp-input-3").unwrap();
    assert_eq!(selected.selected, Some(input(3)), "{selected:?}");
    assert!(selected.error.is_none());
    let preview = request_frame(&mut admin, "mvp-frame-3", 2, 32, 18);
    assert_eq!(pixel(&preview, 8, 8), [210, 90, 30, 255]);

    // The Program cell is not an input tile to select; it changes nothing.
    let program = click(&mut admin, 1, 4, 4, 64, 36, "mvp-program").unwrap();
    assert_eq!(program.selected, None);
    assert!(
        program
            .error
            .as_deref()
            .is_some_and(|error| error.contains("not selectable")),
        "{program:?}"
    );
    let preview = request_frame(&mut admin, "mvp-frame-1", 2, 32, 18);
    assert_eq!(pixel(&preview, 8, 8), [210, 90, 30, 255]);

    // Inputs-only confidence draws only input cells; Program's cell is empty.
    configure(
        &mut admin,
        2,
        2,
        1,
        vec![
            WireMultiviewSource::Program,
            WireMultiviewSource::Input(input(3)),
        ],
        WireMultiviewConfidence::InputsOnly,
        "mvp-inputs-only",
    );
    let empty = click(&mut admin, 2, 4, 4, 64, 36, "mvp-empty").unwrap();
    assert_eq!(empty.selected, None);
    assert!(
        empty
            .error
            .as_deref()
            .is_some_and(|error| error.contains("no multiview cell")),
        "{empty:?}"
    );
    let selected = click(&mut admin, 2, 48, 20, 64, 36, "mvp-inputs-only-cell").unwrap();
    assert_eq!(selected.selected, Some(input(3)));

    // Single-input confidence maps every pixel to that input.
    configure(
        &mut admin,
        2,
        2,
        1,
        vec![
            WireMultiviewSource::Program,
            WireMultiviewSource::Input(input(3)),
        ],
        WireMultiviewConfidence::SingleInput(input(3)),
        "mvp-single",
    );
    let selected = click(&mut admin, 2, 4, 4, 64, 36, "mvp-single-click").unwrap();
    assert_eq!(selected.selected, Some(input(3)), "{selected:?}");

    // A Mix cell is not selectable on Preview and changes nothing.
    configure(
        &mut admin,
        2,
        1,
        1,
        vec![WireMultiviewSource::Mix(1)],
        WireMultiviewConfidence::None,
        "mvp-mix",
    );
    let mix = click(&mut admin, 2, 8, 8, 64, 36, "mvp-mix-click").unwrap();
    assert_eq!(mix.selected, None);
    assert!(
        mix.error
            .as_deref()
            .is_some_and(|error| error.contains("not selectable")),
        "{mix:?}"
    );

    // A Viewer may read multiview state, but neither edit nor click Preview.
    let mut viewer = daemon.connect();
    viewer
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    viewer.handshake_as(Role::Viewer, None);
    let status = exchange(&mut viewer, MultiviewOperation::Status, "mvp-viewer-status")
        .expect("a viewer may read definitions");
    assert_eq!(status.slots.len(), 2);
    let denied = click(&mut viewer, 1, 48, 20, 64, 36, "mvp-viewer-click")
        .expect_err("a viewer lacks select_preview");
    assert_eq!(denied.error.code, "permission_denied", "{denied:?}");
    let denied = exchange(
        &mut viewer,
        MultiviewOperation::Clear { slot: 2 },
        "mvp-viewer-clear",
    )
    .expect_err("a viewer lacks edit_project");
    assert_eq!(denied.error.code, "permission_denied", "{denied:?}");
    drop(viewer);

    // An operator may click Preview but may not edit persisted definitions.
    let mut operator = daemon.connect();
    operator
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    operator.handshake_as(Role::Operator, None);
    let denied = exchange(
        &mut operator,
        MultiviewOperation::Clear { slot: 2 },
        "mvp-operator-clear",
    )
    .expect_err("an operator lacks edit_project");
    assert_eq!(denied.error.code, "permission_denied", "{denied:?}");
    let selected = click(&mut operator, 1, 48, 20, 64, 36, "mvp-operator-click").unwrap();
    assert_eq!(selected.selected, Some(input(3)));
    drop(operator);

    drop(admin);
    daemon.stop();
}

/// SW-011, Protocol 2.186: a multiview routes its confidence view separately
/// from the full grid and draws meters only for the chosen meter sources.
#[test]
#[allow(clippy::too_many_lines)] // configure, two routed frames, chosen meters, and refusal
fn live_multiview_routes_confidence_view_and_chosen_meters() {
    use fm_protocol::{
        MultiviewFrameAssembler, MultiviewFrameImage, MultiviewFrameRequest, MultiviewOperation,
        MultiviewRequest, WireMultiviewConfidence, WireMultiviewConfidenceDisplay,
        WireMultiviewDefinition, WireMultiviewOverlays, WireMultiviewSource, WireMultiviewView,
    };

    let directory = TestDirectory::new("multiview-routing");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);

    admin.send(&WireMessage::MultiviewRequest(MultiviewRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "route-set".into(),
        operation: MultiviewOperation::Set {
            slot: 1,
            definition: WireMultiviewDefinition {
                name: "Routed".into(),
                columns: 2,
                rows: 1,
                sources: vec![
                    WireMultiviewSource::Program,
                    WireMultiviewSource::Input(input(3)),
                ],
                confidence: WireMultiviewConfidence::SingleInput(input(3)),
                confidence_display: WireMultiviewConfidenceDisplay::Separate,
                overlays: WireMultiviewOverlays {
                    labels: false,
                    tally: false,
                    clocks: false,
                    meters: true,
                },
                audio_meters: vec![WireMultiviewSource::Input(input(3))],
            },
        },
    }));
    let set = receive_within(
        &mut admin,
        Duration::from_secs(5),
        "multiview routed set",
        |message| match message {
            WireMessage::MultiviewResponse(response) if response.request_id == "route-set" => {
                Some(response)
            }
            _ => None,
        },
    );
    assert!(set.error.is_none(), "{set:?}");

    let request_frame = |client: &mut Client,
                         request_id: &str,
                         view: WireMultiviewView,
                         width: u16,
                         height: u16|
     -> MultiviewFrameImage {
        client.send(&WireMessage::MultiviewFrameRequest(MultiviewFrameRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.into(),
            slot: 1,
            view,
            width,
            height,
        }));
        let mut assembler = MultiviewFrameAssembler::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match client.receive() {
                WireMessage::MultiviewFrame(part) if part.request_id == request_id => {
                    if let Some(image) = assembler.push(&part).expect("valid frame part") {
                        return image;
                    }
                }
                WireMessage::Error(error) if error.request_id.as_deref() == Some(request_id) => {
                    panic!("multiview frame refused: {:?}", error.error);
                }
                _ => {}
            }
        }
        panic!("timed out waiting for multiview frame {request_id}");
    };
    let pixel = |image: &MultiviewFrameImage, x: u32, y: u32| -> [u8; 4] {
        let start = usize::try_from((y * u32::from(image.width) + x) * 4).unwrap();
        let slice = &image.rgba[start..start + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    };

    // Separate routing keeps the slot frame as the full grid.
    let grid = request_frame(
        &mut admin,
        "route-grid",
        WireMultiviewView::Multiview,
        64,
        36,
    );
    assert_eq!(grid.view, WireMultiviewView::Multiview);
    assert_eq!(pixel(&grid, 8, 18), [12, 34, 56, 255]);
    assert_eq!(pixel(&grid, 48, 18), [210, 90, 30, 255]);
    // Only the chosen Input 3 cell draws a meter bar; the Program cell's
    // right edge stays its picture.
    assert_eq!(pixel(&grid, 53, 31), [0, 220, 0, 255]);
    assert_eq!(pixel(&grid, 21, 18), [12, 34, 56, 255]);

    // The confidence view renders the selected input full-canvas.
    let confidence = request_frame(
        &mut admin,
        "route-confidence",
        WireMultiviewView::Confidence,
        64,
        36,
    );
    assert_eq!(confidence.view, WireMultiviewView::Confidence);
    for (x, y) in [(0, 0), (63, 0), (0, 35), (63, 35), (32, 18)] {
        assert_eq!(pixel(&confidence, x, y), [210, 90, 30, 255], "({x}, {y})");
    }

    // A slot with no confidence mode refuses a confidence-view request.
    admin.send(&WireMessage::MultiviewRequest(MultiviewRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "route-no-conf".into(),
        operation: MultiviewOperation::Set {
            slot: 2,
            definition: WireMultiviewDefinition {
                name: "Grid only".into(),
                columns: 1,
                rows: 1,
                sources: vec![WireMultiviewSource::Program],
                confidence: WireMultiviewConfidence::None,
                confidence_display: WireMultiviewConfidenceDisplay::Separate,
                overlays: WireMultiviewOverlays::NONE,
                audio_meters: Vec::new(),
            },
        },
    }));
    assert!(matches!(
        admin.receive(),
        WireMessage::MultiviewResponse(response) if response.request_id == "route-no-conf"
    ));
    admin.send(&WireMessage::MultiviewFrameRequest(MultiviewFrameRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "route-no-conf-frame".into(),
        slot: 2,
        view: WireMultiviewView::Confidence,
        width: 64,
        height: 36,
    }));
    let refusal = receive_within(
        &mut admin,
        Duration::from_secs(5),
        "multiview confidence refusal",
        |message| match message {
            WireMessage::Error(error)
                if error.request_id.as_deref() == Some("route-no-conf-frame") =>
            {
                Some(error)
            }
            _ => None,
        },
    );
    assert_eq!(refusal.error.code, "not_found", "{refusal:?}");

    drop(admin);
    daemon.stop();
}

/// GX-005: the daemon's title preview fetches a remote http(s) image URI
/// through the shared bounded HTTP client and renders the decoded picture.
#[test]
#[allow(clippy::too_many_lines)] // fetch and refusal paths in one daemon contract
fn title_preview_fetches_remote_image_uris_through_the_wire() {
    use fm_protocol::{TitlePreviewRequest, TitlePreviewSample};
    let directory = TestDirectory::new("title-remote-image");
    let project_path = directory.project_path();
    create_image_title_project(&project_path);

    let mut body = Vec::new();
    image::RgbaImage::from_pixel(4, 2, image::Rgba([10, 200, 30, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut body),
            image::ImageFormat::Png,
        )
        .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut request = [0_u8; 2048];
                    let _ = stream.read(&mut request);
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                    stream.write_all(head.as_bytes()).unwrap();
                    stream.write_all(&body).unwrap();
                    return true;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return false;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        }
    });
    let daemon = Daemon::start_with_env(
        &project_path,
        false,
        &[("FREEMIX_TEST_ALLOW_PRIVATE_HTTP", "1")],
    );
    let mut graphics = daemon.connect();
    graphics
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    graphics.handshake_as(Role::Graphics, None);
    let _ = title_sync(&mut graphics);
    graphics.send(&command(
        "logo",
        "logo-key",
        CommandPayload::SetTitleFields {
            input: input(4),
            base_revision: 1,
            require: fm_protocol::TitleAirRequirement::OffAir,
            fields: vec![fm_protocol::TitleFieldUpdate {
                field: fm_protocol::WireTitleFieldId::new(NonZeroU128::new(1).unwrap()),
                value: fm_protocol::TitleFieldValue::Image {
                    asset_uri: format!("http://{address}/logo.png"),
                },
            }],
        },
    ));
    assert_eq!(accepted_revision(&mut graphics, "logo"), 1);
    let image = title_preview(
        &mut graphics,
        TitlePreviewRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: "remote-logo".into(),
            input: input(4),
            sample: TitlePreviewSample::Hold,
            width: 64,
            height: 36,
            clip: None,
            fields: Vec::new(),
        },
    );
    assert!(server.join().unwrap(), "the daemon did not fetch the image");
    assert_eq!(
        std::fs::read_dir(project_path.join("cache/title-images"))
            .unwrap()
            .count(),
        1
    );
    assert_eq!((image.width, image.height), (64, 36));
    let pixel = |x: u32, y: u32| -> [u8; 4] {
        let start = usize::try_from((y * 64 + x) * 4).unwrap();
        let slice = &image.rgba[start..start + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    };
    for (x, y) in [(8, 8), (23, 15), (16, 12)] {
        assert_eq!(pixel(x, y), [10, 200, 30, 255], "({x}, {y})");
    }
    for (x, y) in [(0, 0), (7, 8), (24, 8), (8, 16)] {
        assert_eq!(pixel(x, y)[3], 0, "({x}, {y})");
    }
    drop(graphics);
    daemon.stop();

    // The same URI without the debug-build loopback permission keeps the
    // placeholder and never connects to the destination.
    let refused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    refused.set_nonblocking(true).unwrap();
    let refused_address = refused.local_addr().unwrap();
    let store = ProjectStore::new(&project_path).unwrap();
    // The daemon was killed before checkpointing its journaled edit; discard
    // that stale batch so the saved refused URL is what the next daemon loads.
    let _ = store.abandon_unapplied_batches().unwrap();
    let rejected = store.load().unwrap();
    let mut project = rejected.project().clone();
    project
        .set_title_fields(
            domain_input(4),
            2,
            vec![fm_model::TitleFieldEntry {
                id: fm_model::TitleFieldId::new(NonZeroU128::new(1).unwrap()),
                value: fm_model::TitleFieldValue::Image {
                    asset_uri: format!("http://{refused_address}/refused-logo.png"),
                },
                revision: 1,
            }],
        )
        .unwrap();
    let configured = StoredProject::from_project(
        project,
        rejected.runtime_routing(),
        rejected.position(),
        Vec::new(),
    )
    .unwrap();
    ProjectStore::new(&project_path)
        .unwrap()
        .save(&configured)
        .unwrap();
    let daemon = Daemon::start_without_once(&project_path);
    let mut graphics = daemon.connect();
    graphics.handshake_as(Role::Graphics, None);
    let _ = title_sync(&mut graphics);
    let image = title_preview(
        &mut graphics,
        TitlePreviewRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: "refused-logo".into(),
            input: input(4),
            sample: TitlePreviewSample::Hold,
            width: 64,
            height: 36,
            clip: None,
            fields: Vec::new(),
        },
    );
    assert!(matches!(
        refused.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
    let start = usize::try_from((8 * 64 + 8) * 4).unwrap();
    assert_ne!(&image.rgba[start..start + 4], &[10, 200, 30, 255]);
    assert_ne!(&image.rgba[start..start + 4], &[0, 0, 0, 0]);
    drop(graphics);
    daemon.stop();
}

/// Protocol 2.24 titles end to end through the daemon: snapshots are
/// completed by `title_state`, a field save is optimistic-concurrency
/// checked, a take fades the title onto channel 2 of Program, the roles are
/// enforced, and the field values and revision survive a kill (journal
/// recovery) and a further restart (checkpointed manifest).
#[test]
#[allow(clippy::too_many_lines)]
fn title_fields_take_and_off_air_round_trip_through_the_daemon() {
    use fm_protocol::{
        MonitorFrameAssembler, MonitorImage, MonitorTap, OverlayTransitionKind,
        TitleAirRequirement, TitleSummary, WireOverlayChannelId,
    };

    let directory = TestDirectory::new("title-commands");
    let project_path = directory.project_path();
    create_title_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    // A previous protocol version is refused; the current one is accepted.
    let previous = ProtocolVersion::new(2, CURRENT_PROTOCOL_VERSION.minor.saturating_sub(1));
    let mut old = daemon.connect();
    old.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: previous,
        build: "process-test".into(),
        client_type: ClientType::Integration,
        desired_role: Role::Viewer,
        resume_cursor: None,
    }));
    assert!(matches!(
        old.receive(),
        WireMessage::HandshakeResponse(response)
            if matches!(&response.outcome, HandshakeOutcome::Rejected { error } if error.code == "protocol_mismatch")
    ));
    drop(old);

    let mut viewer = daemon.connect();
    assert_eq!(
        viewer.handshake_as(Role::Viewer, None).protocol,
        CURRENT_PROTOCOL_VERSION
    );
    let (snapshot, states) = title_sync(&mut viewer);
    assert_eq!(
        snapshot.titles,
        [TitleSummary {
            input: input(4),
            field_revision: 3,
        }]
    );
    assert_title_state(&states[0], 0, 3, 0, (230, 20, 140));

    let mut graphics = daemon.connect();
    graphics.handshake_as(Role::Graphics, None);
    title_sync(&mut graphics);
    graphics.send(&command(
        "save",
        "save-key",
        CommandPayload::SetTitleFields {
            input: input(4),
            base_revision: 3,
            require: TitleAirRequirement::OffAir,
            fields: title_color(10, 200, 30),
        },
    ));
    assert_eq!(accepted_revision(&mut graphics, "save"), 1);
    assert!(matches!(
        durable_event_at(&mut graphics, 1).payload,
        EventPayload::TitleChanged { field_revision: 4, ref fields, .. }
            if *fields == title_color(10, 200, 30)
    ));
    // A save against the old field revision is a stale conflict.
    graphics.send(&command(
        "stale",
        "stale-key",
        CommandPayload::SetTitleFields {
            input: input(4),
            base_revision: 3,
            require: TitleAirRequirement::OffAir,
            fields: title_color(1, 1, 1),
        },
    ));
    assert!(matches!(
        graphics.next_result(),
        CommandResult::Rejected { ref code, current_revision: 1, .. } if code != "permission_denied"
    ));
    let take = |fields| CommandPayload::TakeTitle {
        input: input(4),
        channel: WireOverlayChannelId::new(2).unwrap(),
        base_revision: 4,
        fields,
    };
    permission_denied(&mut graphics, "graphics-take", take(Vec::new()));
    permission_denied(
        &mut graphics,
        "graphics-off",
        CommandPayload::TitleOffAir { input: input(4) },
    );
    permission_denied(
        &mut viewer,
        "viewer-save",
        CommandPayload::SetTitleFields {
            input: input(4),
            base_revision: 4,
            require: TitleAirRequirement::OffAir,
            fields: title_color(1, 1, 1),
        },
    );
    permission_denied(&mut viewer, "viewer-take", take(Vec::new()));
    // The simulated daemon serves two peers at a time.
    drop(viewer);

    // A Studio operator receives monitor frames.
    let mut studio = daemon.connect();
    studio
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    studio.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Operator,
        resume_cursor: None,
    }));
    assert!(matches!(
        studio.receive(),
        WireMessage::HandshakeResponse(_)
    ));
    let (_, states) = title_sync(&mut studio);
    assert_title_state(&states[0], 1, 4, 4, (10, 200, 30));

    // An operator may not edit fields, even as part of a take.
    permission_denied(
        &mut studio,
        "operator-take-fields",
        take(title_color(1, 1, 1)),
    );

    studio.send(&command(
        "fade",
        "fade-key",
        CommandPayload::ConfigureOverlayTransition {
            channel: WireOverlayChannelId::new(2).unwrap(),
            transition: OverlayTransitionKind::Fade,
            duration_frames: 6,
        },
    ));
    assert_eq!(accepted_revision(&mut studio, "fade"), 2);
    studio.send(&command("take", "take-key", take(Vec::new())));
    assert_eq!(accepted_revision(&mut studio, "take"), 3);

    let mut assembler = MonitorFrameAssembler::new();
    let bar = (100, 50, 300, 150);
    let saved = [10, 200, 30, 255];
    let mut taken = false;
    let mut realized = false;
    let mut composited = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !(taken && realized && composited) {
        assert!(
            Instant::now() < deadline,
            "take incomplete: event={taken} realized={realized} monitor={composited}"
        );
        match studio.receive() {
            WireMessage::Event(event) if event.cursor.revision == 3 => {
                let EventPayload::TitleChanged {
                    input: changed,
                    field_revision,
                    overlays,
                    ..
                } = event.payload
                else {
                    panic!("a take publishes title_changed: {event:?}");
                };
                assert_eq!((changed, field_revision), (input(4), 4));
                assert_eq!(overlays[1].source, Some(input(4)));
                assert!(overlays[1].active);
                assert_eq!(overlays[1].transition, OverlayTransitionKind::Fade);
                taken = true;
            }
            WireMessage::RuntimeEvent(runtime) if runtime.revision == 3 => {
                if let RuntimeLifecycleEvent::Realized { domain, .. } = &runtime.event {
                    assert_eq!(domain, "switcher");
                    realized = true;
                }
            }
            WireMessage::MonitorFrame(part) if part.tap == MonitorTap::Program => {
                if let Some(image) = assembler.push(&part).unwrap() {
                    let image: MonitorImage = image;
                    composited |= shows_rectangle(&image, bar, saved, [12, 34, 56, 255]);
                }
            }
            _ => {}
        }
    }
    // On air, a save that requires the title off air is refused.
    graphics.send(&command(
        "save-on-air",
        "save-on-air-key",
        CommandPayload::SetTitleFields {
            input: input(4),
            base_revision: 4,
            require: TitleAirRequirement::OffAir,
            fields: title_color(1, 1, 1),
        },
    ));
    assert!(matches!(
        graphics.next_result(),
        CommandResult::Rejected { ref code, current_revision: 3, .. } if code != "permission_denied"
    ));
    drop(graphics);
    let on_air = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(on_air.realized_overlays[1].source, Some(input(4)));
    assert_eq!(on_air.realized_overlays[1].opacity, u8::MAX);

    studio.send(&command(
        "off",
        "off-key",
        CommandPayload::TitleOffAir { input: input(4) },
    ));
    assert_eq!(accepted_revision(&mut studio, "off"), 4);
    let EventPayload::DesiredSwitcher { overlays, .. } = durable_event_at(&mut studio, 4).payload
    else {
        panic!("title_off_air publishes desired_switcher");
    };
    assert!(!overlays[1].active);
    drop(studio);

    let mut graphics = daemon.connect();
    graphics.handshake_as(Role::Graphics, None);
    title_sync(&mut graphics);
    // The frame loop plays the overlay's six-frame fade out after the
    // take off air is answered; the title is on air until it ends, so the
    // save is refused as on air until then.
    let deadline = Instant::now() + Duration::from_secs(10);
    for attempt in 0.. {
        let id = format!("save-again-{attempt}");
        graphics.send(&command(
            &id,
            &format!("{id}-key"),
            CommandPayload::SetTitleFields {
                input: input(4),
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
                fields: title_color(5, 6, 7),
            },
        ));
        match graphics.next_result() {
            CommandResult::Accepted { revision, .. } => {
                assert_eq!(revision, 5);
                break;
            }
            CommandResult::Rejected { fields, .. }
                if fields.iter().any(|field| field.code == "title_on_air")
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            other @ CommandResult::Rejected { .. } => {
                panic!("expected the save to be accepted once off air, got {other:?}")
            }
        }
    }
    drop(graphics);
    daemon.stop();

    // Journal recovery restores the values and field revision, and the
    // recovered checkpoint keeps them across a further restart.
    for _ in 0..2 {
        let daemon = Daemon::start(&project_path);
        let mut client = daemon.connect();
        client.handshake_as(Role::Viewer, None);
        let (snapshot, states) = title_sync(&mut client);
        assert_eq!(snapshot.revision, 5);
        assert_eq!(
            snapshot.titles,
            [TitleSummary {
                input: input(4),
                field_revision: 5,
            }]
        );
        assert_eq!(states.len(), 1);
        assert_title_state(&states[0], 5, 5, 5, (5, 6, 7));
        drop(client);
        daemon.wait_success();
    }
}

/// Undo and redo through the daemon need the session role to hold the class
/// of the edit they would revert or reapply, not only the project-edit
/// class: Graphics may undo a rename but not a Stinger slot change, exactly
/// as fm-control authorizes it.
#[test]
fn undo_and_redo_need_the_targeted_edit_permission_through_the_daemon() {
    let directory = TestDirectory::new("undo-targeted-permission");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut admin = daemon.connect();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    admin.send(&command(
        "rename",
        "rename-key",
        CommandPayload::RenameInput {
            input: input(1),
            name: "Camera Left".into(),
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "rename"), 1);
    admin.send(&command(
        "stinger",
        "stinger-key",
        CommandPayload::ConfigureStinger {
            slot: WireStingerSlotId::new(8).unwrap(),
            media_input: input(2),
            preload: false,
            cut_point_frames: 7,
            audio_policy: StingerAudioPolicy::Muted,
            missing_media_fallback: StingerMissingMediaFallback::KeepProgram,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "stinger"), 2);

    let undo = || CommandPayload::Undo {
        expected_edit: None,
    };
    let redo = || CommandPayload::Redo {
        expected_edit: None,
    };
    // Two peers at most: the session-level matrix is covered in fm-server.
    let mut graphics = daemon.connect();
    graphics.handshake_as(Role::Graphics, None);
    // Graphics may use history but may not change Stinger slots.
    permission_denied(&mut graphics, "graphics-undo-stinger", undo());

    admin.send(&command("admin-undo", "admin-undo-key", undo()));
    assert_eq!(accepted_revision(&mut admin, "admin-undo"), 3);

    // Redo would reapply the Stinger change; the rename beneath is Graphics'.
    permission_denied(&mut graphics, "graphics-redo-stinger", redo());
    graphics.send(&command("graphics-undo", "graphics-undo-key", undo()));
    assert_eq!(accepted_revision(&mut graphics, "graphics-undo"), 4);
    drop(graphics);
    drop(admin);
    let settled = snapshot_of(&daemon, Role::Viewer);
    assert_eq!(input_name(&settled, 1), "Input 1");
    assert_eq!(settled.stingers, []);
}

#[test]
#[allow(clippy::too_many_lines)]
fn playlist_clock_takes_entries_on_their_frames_and_survives_kill_and_recovery() {
    use fm_protocol::{
        PlaylistEntrySpec, PlaylistLoopMode, PlaylistOperation, PlaylistRunState, PlaylistStart,
        PlaylistTransitionKind,
    };

    fn playlist_event(
        client: &mut Client,
        revision: u64,
    ) -> (u64, PlaylistRunState, WireInputId, WireInputId) {
        match durable_event_at(client, revision).payload {
            EventPayload::PlaylistChanged {
                frame,
                state,
                program,
                preview,
                ..
            } => (frame, state, program, preview),
            other => panic!("expected playlist_changed at {revision}, got {other:?}"),
        }
    }

    let directory = TestDirectory::new("playlist-clock");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let store = ProjectStore::new(&project_path).unwrap();
    let daemon = Daemon::start_without_once(&project_path);

    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();

    let entries = vec![
        PlaylistEntrySpec {
            id: 1,
            input: input(2),
            duration_frames: 10,
            follow_media: false,
            transition: PlaylistTransitionKind::Cut,
            transition_frames: 0,
            stinger_slot: None,
            enabled: true,
        },
        PlaylistEntrySpec {
            id: 2,
            input: input(1),
            duration_frames: 10,
            follow_media: false,
            transition: PlaylistTransitionKind::Fade,
            transition_frames: 5,
            stinger_slot: None,
            enabled: true,
        },
    ];
    admin.send(&command(
        "set-playlist",
        "set-playlist-key",
        CommandPayload::SetPlaylist {
            loop_mode: PlaylistLoopMode::Off,
            entries: entries.clone(),
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "set-playlist"), 1);
    match durable_event_at(&mut admin, 1).payload {
        EventPayload::PlaylistChanged {
            frame: 0,
            loop_mode: PlaylistLoopMode::Off,
            entries: replicated,
            state: PlaylistRunState::Stopped,
            ..
        } => assert_eq!(replicated, entries),
        other => panic!("expected the stopped playlist, got {other:?}"),
    }

    // Only the daemon's clock may advance the playlist.
    admin.send(&command(
        "client-advance",
        "client-advance-key",
        CommandPayload::PlaylistAdvance { frame: 11 },
    ));
    assert!(matches!(
        admin.next_result(),
        CommandResult::Rejected { code, current_revision: 1, .. } if code == "unavailable"
    ));

    // Started on frame 1, the first entry is due ten frames later.
    let started_at = Instant::now();
    admin.send(&command(
        "start-playlist",
        "start-playlist-key",
        CommandPayload::PlaylistControl {
            operation: PlaylistOperation::Start {
                at: PlaylistStart::AfterFrames(10),
                from: None,
            },
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "start-playlist"), 2);
    assert_eq!(
        playlist_event(&mut admin, 2),
        (
            1,
            PlaylistRunState::Armed {
                start_frame: 11,
                from: None
            },
            input(1),
            input(2)
        )
    );

    // The clock takes each entry to Program on exactly its frame, paced by
    // wall time (25 fps), and finishes after the last one.
    let (frame, state, program, preview) = playlist_event(&mut admin, 3);
    assert!(
        started_at.elapsed() >= Duration::from_millis(300),
        "the first entry aired after {:?}",
        started_at.elapsed()
    );
    assert_eq!((frame, program, preview), (11, input(2), input(1)));
    assert!(matches!(
        state,
        PlaylistRunState::Playing {
            entry: 1,
            started_frame: 11,
            ..
        }
    ));
    let (frame, state, program, preview) = playlist_event(&mut admin, 4);
    assert_eq!((frame, program, preview), (21, input(1), input(2)));
    assert!(matches!(
        state,
        PlaylistRunState::Playing {
            entry: 2,
            started_frame: 21,
            ..
        }
    ));
    assert_eq!(
        playlist_event(&mut admin, 5),
        (
            31,
            PlaylistRunState::Finished { last: Some(2) },
            input(1),
            input(2)
        )
    );
    // A client joining late learns the whole playlist from the
    // `playlist_state` that completes its snapshot (Protocol 2.26).
    let (finished, playlist) = playlist_sync(&daemon);
    assert_eq!(finished.revision, 5);
    assert_eq!(finished.realized_program, input(1));
    assert!(finished.playlist_follows);
    assert_eq!(
        finished.frame_rate,
        fm_types::FrameRate::new(25, 1).unwrap()
    );
    assert_eq!(
        (
            playlist.revision,
            playlist.loop_mode,
            &playlist.entries,
            playlist.state
        ),
        (
            5,
            PlaylistLoopMode::Off,
            &entries,
            PlaylistRunState::Finished { last: Some(2) }
        )
    );
    assert!(playlist.frame >= 31, "{}", playlist.frame);
    drop(admin);
    daemon.stop();

    // The clock's advances are journaled like any command, so replay
    // reproduces the exact frames and the finished playlist.
    assert_eq!(store.scan_journal().unwrap().batches().len(), 5);
    let daemon = Daemon::start(&project_path);
    let (recovered, playlist) = playlist_sync(&daemon);
    assert_eq!(recovered.revision, 5);
    assert_eq!(recovered.desired_program, input(1));
    assert_eq!(playlist.entries, entries);
    assert_eq!(playlist.state, PlaylistRunState::Finished { last: Some(2) });
    daemon.wait_success();

    let checkpointed = store.load().unwrap();
    assert_eq!(checkpointed.position().revision, 5);
    let playlist = checkpointed.project().playlist();
    assert_eq!(playlist.loop_mode, fm_model::PlaylistLoop::Off);
    assert_eq!(
        playlist
            .entries
            .iter()
            .map(|entry| (entry.id, entry.input, entry.duration_frames))
            .collect::<Vec<_>>(),
        vec![(1, domain_input(2), 10), (2, domain_input(1), 10)]
    );
    assert_eq!(
        playlist.state,
        fm_model::PlaylistRunState::Finished { last: Some(2) }
    );
}

/// A pause on the simulated daemon holds the entry where the show's wall
/// clock had played it to, not where the engine's frame cursor last stopped
/// (the simulated engine renders frames only while executing commands), and
/// that position survives a kill and recovery.
#[test]
fn simulated_playlist_pause_holds_the_wall_clock_position_across_recovery() {
    use fm_protocol::{
        PlaylistEntrySpec, PlaylistLoopMode, PlaylistOperation, PlaylistRunState, PlaylistStart,
        PlaylistTransitionKind,
    };

    fn playlist_state(client: &mut Client, revision: u64) -> PlaylistRunState {
        match durable_event_at(client, revision).payload {
            EventPayload::PlaylistChanged { state, .. } => state,
            other => panic!("expected playlist_changed at {revision}, got {other:?}"),
        }
    }

    let directory = TestDirectory::new("playlist-pause");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();

    // One 20 s entry at 25 fps, entered with a 24-frame slide.
    admin.send(&command(
        "set-playlist",
        "set-playlist-key",
        CommandPayload::SetPlaylist {
            loop_mode: PlaylistLoopMode::Off,
            entries: vec![PlaylistEntrySpec {
                id: 1,
                input: input(2),
                duration_frames: 500,
                follow_media: false,
                transition: PlaylistTransitionKind::Slide,
                transition_frames: 24,
                stinger_slot: None,
                enabled: true,
            }],
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "set-playlist"), 1);
    let _ = playlist_state(&mut admin, 1);
    admin.send(&command(
        "start-playlist",
        "start-playlist-key",
        CommandPayload::PlaylistControl {
            operation: PlaylistOperation::Start {
                at: PlaylistStart::Now,
                from: None,
            },
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "start-playlist"), 2);
    assert!(matches!(
        playlist_state(&mut admin, 2),
        PlaylistRunState::Playing { entry: 1, .. }
    ));
    let started = Instant::now();
    std::thread::sleep(Duration::from_millis(1_600));
    admin.send(&command(
        "pause-playlist",
        "pause-playlist-key",
        CommandPayload::PlaylistControl {
            operation: PlaylistOperation::Pause,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "pause-playlist"), 3);
    let played = started.elapsed();
    let PlaylistRunState::Paused {
        entry: 1,
        elapsed_frames,
        ..
    } = playlist_state(&mut admin, 3)
    else {
        panic!("expected the entry paused");
    };
    // 1.6 s at 25 fps is 40 frames; the slide alone is 24.
    let upper = u64::try_from(played.as_millis() / 40).unwrap() + 2;
    assert!(
        (38..=upper).contains(&elapsed_frames),
        "paused at {elapsed_frames} frames after {played:?}"
    );
    let (_, paused) = playlist_sync(&daemon);
    assert!(matches!(
        paused.state,
        PlaylistRunState::Paused { elapsed_frames: e, .. } if e == elapsed_frames
    ));
    drop(admin);
    daemon.stop();

    // Journal replay reproduces the paused position exactly.
    let daemon = Daemon::start(&project_path);
    let (_, recovered) = playlist_sync(&daemon);
    assert!(
        matches!(
            recovered.state,
            PlaylistRunState::Paused { entry: 1, elapsed_frames: e, .. } if e == elapsed_frames
        ),
        "recovered {:?}",
        recovered.state
    );
    daemon.wait_success();
}

/// Reads the snapshot, its `title_state` records, and the
/// `title_animation_state` of every announced title (Protocol 2.29), and
/// then every title's `title_layout_state` (Protocol 2.30), which must be
/// the stored template's layout; the title project announces no playlist
/// and no grades.
fn title_animation_sync(
    client: &mut Client,
) -> (
    fm_protocol::SnapshotMessage,
    Vec<fm_protocol::TitleAnimationStateMessage>,
) {
    let (snapshot, _) = title_sync(client);
    assert!(!snapshot.playlist_follows);
    assert_eq!(snapshot.grade_states, 0);
    let states = snapshot
        .titles
        .iter()
        .map(|_| match client.receive() {
            WireMessage::TitleAnimationState(state) => state,
            other => panic!("expected title_animation_state after the title states, got {other:?}"),
        })
        .collect();
    // Protocol 2.30: then each title's layout, derived from its template.
    for title in &snapshot.titles {
        match client.receive() {
            WireMessage::TitleLayoutState(state) => {
                assert_eq!(
                    (state.revision, state.input),
                    (snapshot.revision, title.input)
                );
                assert_eq!(
                    *state.layout,
                    fm_control::title_layout_to_wire(&process_title_template())
                );
                assert_ne!(state.layout.elements, []);
            }
            other => {
                panic!("expected title_layout_state after the animation states, got {other:?}")
            }
        }
    }
    (snapshot, states)
}

/// The process title's template with `animation`, rendered exactly as the
/// daemon's preview contract states: `fm_titles` `render_sampled` at the
/// template size with input 4's persisted bar color, nearest-neighbor scaled,
/// then straight alpha.
fn expected_title_preview(
    animation: &fm_titles::TitleAnimation,
    sample: fm_titles::AnimSample,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let store_template = {
        let mut template = process_title_template();
        template.animation = animation.clone();
        template
    };
    let mut scene = store_template
        .instantiate(fm_titles::TitleId::new(NonZeroU128::new(4).unwrap()))
        .unwrap();
    scene
        .update_fields(
            scene.revision(),
            &[(
                fm_titles::FieldId::new(NonZeroU128::new(1).unwrap()),
                fm_titles::FieldValue::Color(fm_titles::Color::new(230, 20, 140, 255)),
            )],
        )
        .unwrap();
    let output = fm_titles::ReferenceRenderer
        .render_sampled(&scene, 0, &fm_titles::AssetCatalog::new(), sample)
        .unwrap();
    let frame = fm_video::scale_nearest(&output.frame, width, height).unwrap();
    let row_bytes = usize::try_from(width).unwrap() * 4;
    let mut pixels = Vec::new();
    for row in frame.pixels().chunks(frame.stride()) {
        for &[red, green, blue, alpha] in row[..row_bytes].as_chunks::<4>().0 {
            pixels.extend_from_slice(&match alpha {
                0 => [0; 4],
                u8::MAX => [red, green, blue, alpha],
                _ => {
                    let wide = u16::from(alpha);
                    let straight = |value: u8| {
                        u8::try_from((u16::from(value) * 255 + wide / 2) / wide).unwrap()
                    };
                    [straight(red), straight(green), straight(blue), alpha]
                }
            });
        }
    }
    pixels
}

/// Sends `request` and assembles the `title_preview_frame` parts that
/// answer it.
fn title_preview(
    client: &mut Client,
    request: fm_protocol::TitlePreviewRequest,
) -> fm_protocol::TitlePreviewImage {
    let request_id = request.request_id.clone();
    client.send(&WireMessage::TitlePreviewRequest(request));
    let mut assembler = fm_protocol::TitlePreviewAssembler::new();
    loop {
        match client.receive() {
            WireMessage::TitlePreviewFrame(part) => {
                assert_eq!(part.request_id, request_id);
                if let Some(image) = assembler.push(&part).unwrap() {
                    return image;
                }
            }
            WireMessage::Error(error) => panic!("preview refused: {error:?}"),
            _ => assert!(!assembler.is_in_progress(), "a preview group is atomic"),
        }
    }
}

/// GX-011 stage 4a end to end: animation edits are revision-checked
/// `EditProject` commands with undo, replicated to every session as
/// `title_animation_changed` and `title_animation_state`, previewed exactly
/// (the saved animation or an unsaved draft), and persisted into the stored
/// template through a kill (journal recovery) and a further restart.
#[test]
#[allow(clippy::too_many_lines)]
fn title_animation_edits_preview_exactly_and_persist_through_restart() {
    use fm_protocol::{
        TitlePreviewRequest, TitlePreviewSample, WireTitleElementId, title_clip_wire_bytes,
    };
    use fm_titles::fm_animation::{AnimationPreset, ClipPosition, ClipState, Phase};

    let directory = TestDirectory::new("title-animation");
    let project_path = directory.project_path();
    create_title_project(&project_path);
    let element = WireTitleElementId::new(NonZeroU128::new(1).unwrap());
    let to_wire = |clip: &fm_titles::TitleClip| {
        let tracks = clip
            .tracks()
            .iter()
            .map(|track| {
                fm_titles::fm_animation::Track::new(
                    fm_titles::fm_animation::TrackKey::new(
                        WireTitleElementId::new(track.key.target.get()),
                        track.key.phase,
                        track.key.property,
                    ),
                    track.keys.clone(),
                )
            })
            .collect();
        fm_protocol::WireTitleClip::from_tracks(
            clip.timebase(),
            clip.in_frames(),
            clip.out_frames(),
            tracks,
        )
        .unwrap()
    };
    let mut faded = process_title_template();
    faded
        .apply_animation_preset(
            fm_titles::ElementId::new(NonZeroU128::new(1).unwrap()),
            Phase::In,
            AnimationPreset::Fade,
            10,
        )
        .unwrap();
    let faded_clip = to_wire(&faded.animation.clip);

    let daemon = Daemon::start_without_once(&project_path);
    let mut viewer = daemon.connect();
    viewer.handshake_as(Role::Viewer, None);
    let (snapshot, states) = title_animation_sync(&mut viewer);
    assert_eq!(states.len(), 1);
    assert_eq!(
        (
            states[0].revision,
            states[0].input,
            states[0].animation_revision
        ),
        (snapshot.revision, input(4), 0)
    );
    assert_eq!(
        *states[0].clip,
        to_wire(&fm_titles::TitleAnimation::default().clip)
    );
    let preset = CommandPayload::ApplyTitleAnimationPreset {
        input: input(4),
        base_revision: 0,
        element,
        phase: Phase::In,
        preset: AnimationPreset::Fade,
        frames: 10,
    };
    permission_denied(&mut viewer, "viewer-preset", preset.clone());
    let viewer_preview = TitlePreviewRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "viewer-preview".into(),
        input: input(4),
        sample: TitlePreviewSample::Hold,
        width: 64,
        height: 36,
        clip: None,
        fields: Vec::new(),
    };
    viewer.send(&WireMessage::TitlePreviewRequest(viewer_preview));
    loop {
        if let WireMessage::Error(error) = viewer.receive() {
            assert_eq!(error.request_id.as_deref(), Some("viewer-preview"));
            assert_eq!(error.error.code, "permission_denied");
            break;
        }
    }

    let mut graphics = daemon.connect();
    graphics
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    graphics.handshake_as(Role::Graphics, None);
    title_animation_sync(&mut graphics);
    graphics.send(&command("preset", "preset-key", preset));
    assert_eq!(accepted_revision(&mut graphics, "preset"), 1);
    let changed = EventPayload::TitleAnimationChanged {
        inputs: vec![input(4)],
        animation_revision: 1,
        clip: Box::new(faded_clip.clone()),
    };
    assert_eq!(durable_event_at(&mut graphics, 1).payload, changed);
    assert_eq!(durable_event_at(&mut viewer, 1).payload, changed);

    // A second editor still based on revision 0 conflicts.
    graphics.send(&command(
        "stale",
        "stale-key",
        CommandPayload::StretchTitleAnimation {
            input: input(4),
            base_revision: 0,
            phase: Phase::In,
            frames: 20,
        },
    ));
    assert!(matches!(
        graphics.next_result(),
        CommandResult::Rejected { ref code, .. } if code == "conflict"
    ));
    // Undo restores the empty clip and redo the faded one, each a new
    // animation revision.
    for (id, payload, revision, clip) in [
        (
            "undo",
            CommandPayload::Undo {
                expected_edit: None,
            },
            2,
            to_wire(&fm_titles::TitleAnimation::default().clip),
        ),
        (
            "redo",
            CommandPayload::Redo {
                expected_edit: None,
            },
            3,
            faded_clip.clone(),
        ),
    ] {
        graphics.send(&command(id, &format!("{id}-key"), payload));
        let accepted = accepted_revision(&mut graphics, id);
        assert_eq!(
            durable_event_at(&mut graphics, accepted).payload,
            EventPayload::TitleAnimationChanged {
                inputs: vec![input(4)],
                animation_revision: revision,
                clip: Box::new(clip),
            }
        );
    }

    // The exact preview of the saved animation, mid-fade, is what
    // `render_sampled` draws for it.
    let mid_fade = ClipState::In(ClipPosition::frame(5));
    let image = title_preview(
        &mut graphics,
        TitlePreviewRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: "saved".into(),
            input: input(4),
            sample: TitlePreviewSample::In { frame: 5 },
            width: 640,
            height: 360,
            clip: None,
            fields: Vec::new(),
        },
    );
    assert_eq!(
        (image.input, image.animation_revision, image.draft),
        (input(4), 3, false)
    );
    assert_eq!((image.width, image.height), (640, 360));
    let expected = expected_title_preview(&faded.animation, mid_fade, 640, 360);
    assert_eq!(&*image.rgba, expected.as_slice());
    assert!(
        image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] > 0 && pixel[3] < 255),
        "mid-fade pixels are partly transparent"
    );

    // An unsaved draft renders instead of the saved animation.
    let mut draft = faded.clone();
    draft.stretch_animation(Phase::In, 20).unwrap();
    let image = title_preview(
        &mut graphics,
        TitlePreviewRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: "draft".into(),
            input: input(4),
            sample: TitlePreviewSample::In { frame: 5 },
            width: 320,
            height: 180,
            clip: Some(Box::new(to_wire(&draft.animation.clip))),
            fields: Vec::new(),
        },
    );
    assert!(image.draft);
    assert_eq!(image.animation_revision, 3);
    assert_eq!(
        &*image.rgba,
        expected_title_preview(&draft.animation, mid_fade, 320, 180).as_slice()
    );
    assert!(
        title_clip_wire_bytes(&to_wire(&draft.animation.clip))
            <= fm_protocol::MAX_TITLE_ANIMATION_BYTES
    );
    drop(graphics);
    drop(viewer);
    daemon.stop();

    // A kill: recovery replays the journal and commits the staged template.
    let template_path = ProjectStore::new(&project_path)
        .unwrap()
        .assets_root()
        .join(TITLE_TEMPLATE_KEY);
    for restart in ["recovered", "restarted"] {
        let daemon = Daemon::start_without_once(&project_path);
        let mut viewer = daemon.connect();
        viewer.handshake_as(Role::Viewer, None);
        let (_, states) = title_animation_sync(&mut viewer);
        assert_eq!(states[0].animation_revision, 3, "{restart}");
        assert_eq!(*states[0].clip, faded_clip, "{restart}");
        let stored =
            fm_persistence::decode_title_template(&fs::read_to_string(&template_path).unwrap())
                .unwrap();
        assert_eq!(
            stored.template.animation,
            fm_titles::TitleAnimation::new(faded.animation.clip.clone(), 3),
            "{restart}"
        );
        let staged = fs::read_dir(template_path.parent().unwrap())
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".staged-")
            })
            .count();
        assert_eq!(staged, 0, "{restart}: every staged copy is committed");
        drop(viewer);
        daemon.stop();
    }
}

/// Reads the snapshot of the scene project (no titles, playlist, or
/// grades) and its Protocol 2.31 `scene_animation_state` and
/// `scene_layout_state` records.
fn scene_animation_sync(
    client: &mut Client,
) -> (
    fm_protocol::SnapshotMessage,
    fm_protocol::SceneAnimationStateMessage,
) {
    let snapshot = client.receive_snapshot();
    assert_eq!(snapshot.titles, []);
    assert!(!snapshot.playlist_follows);
    assert_eq!(snapshot.grade_states, 0);
    assert_eq!(snapshot.scenes, [input(4)]);
    let WireMessage::SceneAnimationState(state) = client.receive() else {
        panic!("expected scene_animation_state after the snapshot");
    };
    let scene = fm_protocol::WireSceneId::from_domain(scene_id(1));
    assert_eq!(
        (state.revision, state.input, state.scene),
        (snapshot.revision, input(4), scene)
    );
    assert_eq!(snapshot.layout_scenes, [scene]);
    match client.receive() {
        WireMessage::SceneLayoutState(layout) => {
            assert_eq!(
                (layout.revision, layout.scene, layout.name.as_str()),
                (snapshot.revision, scene, "Program scene")
            );
            assert_eq!(
                layout.layout.layers[0].source,
                fm_protocol::WireSceneLayerSource::Input(input(1))
            );
            assert_eq!((layout.layout.width, layout.layout.height), (1_920, 1_080));
            assert_eq!(layout.layout.layers.len(), 1);
            assert_eq!(layout.layout.layers[0].id.get().get(), 2);
            assert_eq!(layout.layout.layers[0].name, "Source");
        }
        other => panic!("expected scene_layout_state after the animation state, got {other:?}"),
    }
    (snapshot, state)
}

/// GX-011 stage 5, Protocol 2.31: scene animation edits are revision-checked
/// `EditProject` commands replicated as `scene_animation_changed` and
/// `scene_animation_state`, a switch to an animated scene is accepted and
/// realized, and the edited animation persists in the stored project
/// through a restart.
#[test]
#[allow(clippy::too_many_lines)]
fn scene_animation_edits_replicate_and_persist_through_restart() {
    use fm_model::fm_animation::{AnimationPreset, Phase};
    use fm_protocol::WireSceneLayerId;

    let directory = TestDirectory::new("scene-animation");
    let project_path = directory.project_path();
    create_scene_program_project(&project_path);
    let layer = WireSceneLayerId::new(NonZeroU32::new(2).unwrap());
    let mut expected = ProjectStore::new(&project_path)
        .unwrap()
        .load()
        .unwrap()
        .project()
        .scene(scene_id(1))
        .unwrap()
        .clone();
    expected
        .apply_animation_preset(
            fm_model::LayerId::new(2).unwrap(),
            Phase::In,
            AnimationPreset::Fade,
            10,
            1_920,
            1_080,
        )
        .unwrap();
    let faded_clip = fm_control::scene_clip_to_wire(&expected.animation.clip);

    let daemon = Daemon::start_without_once(&project_path);
    let mut viewer = daemon.connect();
    viewer.handshake_as(Role::Viewer, None);
    let (_, state) = scene_animation_sync(&mut viewer);
    assert_eq!(state.animation_revision, 0);
    let preset = CommandPayload::ApplySceneAnimationPreset {
        input: input(4),
        base_revision: 0,
        layer,
        phase: Phase::In,
        preset: AnimationPreset::Fade,
        frames: 10,
    };
    permission_denied(&mut viewer, "viewer-preset", preset.clone());

    let mut graphics = daemon.connect();
    graphics.handshake_as(Role::Graphics, None);
    scene_animation_sync(&mut graphics);
    graphics.send(&command("preset", "preset-key", preset));
    assert_eq!(accepted_revision(&mut graphics, "preset"), 1);
    let changed = EventPayload::SceneAnimationChanged {
        inputs: vec![input(4)],
        animation_revision: 1,
        clip: Box::new(faded_clip.clone()),
    };
    assert_eq!(durable_event_at(&mut graphics, 1).payload, changed);
    assert_eq!(durable_event_at(&mut viewer, 1).payload, changed);

    // A stale base revision conflicts.
    graphics.send(&command(
        "stale",
        "stale-key",
        CommandPayload::StretchSceneAnimation {
            input: input(4),
            base_revision: 0,
            phase: Phase::In,
            frames: 20,
        },
    ));
    match graphics.next_result() {
        CommandResult::Rejected { id, code, .. } => {
            assert_eq!((id.as_str(), code.as_str()), ("stale", "conflict"));
        }
        other @ CommandResult::Accepted { .. } => panic!("expected a conflict, got {other:?}"),
    }

    // Switching away and back to the animated scene plays its In phase
    // within the command.
    let mut operator = daemon.connect();
    operator.handshake_as(Role::Operator, None);
    scene_animation_sync(&mut operator);
    operator.send(&command("away", "away-key", CommandPayload::Cut));
    assert_eq!(accepted_revision(&mut operator, "away"), 2);
    operator.send(&command("back", "back-key", CommandPayload::Cut));
    assert_eq!(accepted_revision(&mut operator, "back"), 3);
    drop(operator);
    drop(graphics);
    drop(viewer);
    daemon.stop();

    for restart in ["recovered", "restarted"] {
        let daemon = Daemon::start_without_once(&project_path);
        let mut viewer = daemon.connect();
        viewer.handshake_as(Role::Viewer, None);
        let (snapshot, state) = scene_animation_sync(&mut viewer);
        assert_eq!(snapshot.desired_program, input(4), "{restart}");
        assert_eq!(state.animation_revision, 1, "{restart}");
        assert_eq!(*state.clip, faded_clip, "{restart}");
        drop(viewer);
        daemon.stop();
        let stored = ProjectStore::new(&project_path).unwrap().load().unwrap();
        assert_eq!(
            stored.project().scene(scene_id(1)).unwrap().animation,
            expected.animation,
            "{restart}"
        );
    }
}

/// Sends `request` and assembles the `scene_preview_frame` parts that
/// answer it, or returns the error that refused it.
fn scene_preview(
    client: &mut Client,
    request: fm_protocol::ScenePreviewRequest,
) -> Result<fm_protocol::ScenePreviewImage, fm_protocol::ErrorMessage> {
    let request_id = request.request_id.clone();
    client.send(&WireMessage::ScenePreviewRequest(request));
    let mut assembler = fm_protocol::TitlePreviewAssembler::new();
    loop {
        match client.receive() {
            WireMessage::ScenePreviewFrame(part) => {
                assert_eq!(part.request_id, request_id);
                if let Some(image) = assembler.push(&part).unwrap() {
                    return Ok(image);
                }
            }
            WireMessage::Error(error) if error.request_id.as_deref() == Some(&request_id) => {
                return Err(error);
            }
            _ => assert!(!assembler.is_in_progress(), "a preview group is atomic"),
        }
    }
}

/// GX-011, Protocol 2.32: an exact scene preview needs `EditProject`,
/// composes the engine's scene (or an unsaved draft clip) at the requested
/// size, answers another input with its own picture (2.97), and refuses
/// unknown inputs and frames past the phase.
#[test]
#[allow(clippy::too_many_lines)]
fn scene_previews_compose_the_scene_or_a_draft_exactly() {
    use fm_model::fm_animation::{AnimationPreset, Phase};
    use fm_protocol::{ScenePreviewRequest, TitlePreviewSample};

    let directory = TestDirectory::new("scene-preview");
    let project_path = directory.project_path();
    create_scene_program_project(&project_path);
    let mut faded = ProjectStore::new(&project_path)
        .unwrap()
        .load()
        .unwrap()
        .project()
        .scene(scene_id(1))
        .unwrap()
        .clone();
    faded
        .apply_animation_preset(
            fm_model::LayerId::new(2).unwrap(),
            Phase::In,
            AnimationPreset::Fade,
            10,
            1_920,
            1_080,
        )
        .unwrap();
    let request = |id: &str, input_id: u128, sample, clip| ScenePreviewRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: id.into(),
        input: input(input_id),
        sample,
        width: 64,
        height: 36,
        clip,
    };

    let daemon = Daemon::start_without_once(&project_path);
    let mut viewer = daemon.connect();
    viewer.handshake_as(Role::Viewer, None);
    scene_animation_sync(&mut viewer);
    let denied = scene_preview(
        &mut viewer,
        request("viewer", 4, TitlePreviewSample::Hold, None),
    )
    .unwrap_err();
    assert_eq!(denied.error.code, "permission_denied");

    let mut graphics = daemon.connect();
    graphics
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    graphics.handshake_as(Role::Graphics, None);
    scene_animation_sync(&mut graphics);
    let saved = scene_preview(
        &mut graphics,
        request("saved", 4, TitlePreviewSample::Hold, None),
    )
    .unwrap();
    assert_eq!(
        (
            saved.input,
            saved.animation_revision,
            saved.draft,
            saved.width,
            saved.height
        ),
        (input(4), 0, false, 64, 36)
    );
    assert_eq!(saved.rgba.len(), 64 * 36 * 4);
    assert!(
        saved
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] > 0)
    );

    // The draft fades the only layer in: its first In frame shows nothing
    // of it, unlike the saved scene, and nothing was saved.
    let draft = scene_preview(
        &mut graphics,
        request(
            "draft",
            4,
            TitlePreviewSample::In { frame: 0 },
            Some(Box::new(fm_control::scene_clip_to_wire(
                &faded.animation.clip,
            ))),
        ),
    )
    .unwrap();
    assert_eq!((draft.animation_revision, draft.draft), (0, true));
    assert_ne!(draft.rgba, saved.rgba);

    // Protocol 2.97: another input answers with its own picture (what a
    // layer key samples), without a draft clip; an unknown input is
    // refused.
    let picture = scene_preview(
        &mut graphics,
        request("input-picture", 2, TitlePreviewSample::Hold, None),
    )
    .unwrap();
    assert_eq!(
        (
            picture.input,
            picture.animation_revision,
            picture.draft,
            picture.width,
            picture.height
        ),
        (input(2), 0, false, 64, 36)
    );
    assert!(
        picture
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == u8::MAX)
    );
    let drafted = scene_preview(
        &mut graphics,
        request(
            "input-draft",
            2,
            TitlePreviewSample::Hold,
            Some(Box::new(fm_control::scene_clip_to_wire(
                &faded.animation.clip,
            ))),
        ),
    )
    .unwrap_err();
    assert_eq!(drafted.error.code, "invalid_request");
    let unknown = scene_preview(
        &mut graphics,
        request("unknown", 99, TitlePreviewSample::Hold, None),
    )
    .unwrap_err();
    assert_eq!(unknown.error.code, "not_found");
    let past = scene_preview(
        &mut graphics,
        request("past", 4, TitlePreviewSample::In { frame: 1_000 }, None),
    )
    .unwrap_err();
    assert_eq!(past.error.code, "invalid_request");
    drop(graphics);
    drop(viewer);
    daemon.stop();
}

/// GX-011: an exact scene preview composes a nested scene (here scene 1,
/// shown full-canvas by scene 2's only layer) on its own canvas, exactly
/// as the nested scene previews by itself.
#[test]
fn scene_previews_compose_nested_scenes() {
    use fm_protocol::{ScenePreviewRequest, TitlePreviewSample};

    let directory = TestDirectory::new("scene-preview-nested");
    let project_path = directory.project_path();
    create_scene_program_project(&project_path);
    let store = ProjectStore::new(&project_path).unwrap();
    let stored = store.load().unwrap();
    let mut project = stored.project().clone();
    let mut nested = project.scene(scene_id(1)).unwrap().clone();
    nested.id = scene_id(2);
    nested.name = "Nesting scene".into();
    let layer = &mut nested.layers[0];
    layer.source = SourceRef::Scene(scene_id(1));
    layer.geometry = LayerGeometry::new(0, 0, 1_920, 1_080, Rotation::Deg0);
    layer.mask = None;
    project.add_scene(nested);
    project.add_input(Input {
        id: domain_input(5),
        name: "Nesting scene".into(),
        kind: InputKind::Scene {
            scene_id: scene_id(2),
            audio_source: None,
        },
        required_capabilities: Vec::new(),
    });
    let routing = RuntimeRouting {
        desired_program_id: Some(domain_input(4)),
        realized_program_id: Some(domain_input(4)),
        desired_preview_id: Some(domain_input(2)),
        realized_preview_id: Some(domain_input(2)),
    };
    store
        .save(
            &StoredProject::from_project(project, routing, stored.position(), Vec::new()).unwrap(),
        )
        .unwrap();

    let daemon = Daemon::start_without_once(&project_path);
    let mut graphics = daemon.connect();
    graphics
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    graphics.handshake_as(Role::Graphics, None);
    let snapshot = graphics.receive_snapshot();
    assert_eq!(snapshot.scenes, [input(4), input(5)]);
    assert_eq!(snapshot.layout_scenes.len(), 2);
    // Two scene_animation_state and two scene_layout_state records follow.
    for _ in 0..4 {
        match graphics.receive() {
            WireMessage::SceneAnimationState(_) | WireMessage::SceneLayoutState(_) => {}
            other => panic!("expected scene animation and layout states, got {other:?}"),
        }
    }
    let request = |id: &str, input_id: u128| ScenePreviewRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: id.into(),
        input: input(input_id),
        sample: TitlePreviewSample::Hold,
        width: 64,
        height: 36,
        clip: None,
    };
    let direct = scene_preview(&mut graphics, request("direct", 4)).unwrap();
    let nesting = scene_preview(&mut graphics, request("nesting", 5)).unwrap();
    assert_eq!(nesting.input, input(5));
    assert!(
        direct
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[0] > 0)
    );
    assert_eq!(nesting.rgba, direct.rgba);
    drop(graphics);
    daemon.stop();
}

/// GX-011, Protocol 2.34 end to end: a user preset saved to the library is
/// replicated as `animation_preset_changed`, applies to a scene layer by
/// id, and after a restart the snapshot announces it as the last follow-on
/// record (`animation_preset_state`, after the scene layout).
#[test]
#[allow(clippy::too_many_lines)]
fn animation_presets_replicate_apply_and_persist_through_restart() {
    use fm_model::fm_animation::{
        Easing, Keyframe, MotionClip, MotionTarget, Phase, PhaseMotion, Property, Timebase, Track,
        TrackKey, Value,
    };
    use fm_protocol::{AnimationPresetChange, AnimationPresetEntry, WireSceneLayerId};

    let directory = TestDirectory::new("animation-presets");
    let project_path = directory.project_path();
    create_scene_program_project(&project_path);
    let preset = NonZeroU32::new(1).unwrap();
    let clip = MotionClip::from_tracks(
        Timebase::new(FrameRate::new(30, 1).unwrap()),
        10,
        0,
        vec![Track::new(
            TrackKey::new(MotionTarget, Phase::In, Property::PositionY),
            vec![
                Keyframe::new(0, Value::Scalar(300), Easing::CubicOut),
                Keyframe::new(10, Value::Scalar(0), Easing::Linear),
            ],
        )],
    )
    .unwrap();
    let motion = PhaseMotion::new(clip, 1_920, 1_080).unwrap();
    let entry = AnimationPresetEntry {
        preset,
        name: "Rise".into(),
        phase: Phase::In,
        motion: Box::new(motion.clone()),
    };
    let mut expected = ProjectStore::new(&project_path)
        .unwrap()
        .load()
        .unwrap()
        .project()
        .scene(scene_id(1))
        .unwrap()
        .clone();
    expected
        .apply_animation_motion(fm_model::LayerId::new(2).unwrap(), Phase::In, &motion, 15)
        .unwrap();

    let daemon = Daemon::start_without_once(&project_path);
    let mut viewer = daemon.connect();
    viewer.handshake_as(Role::Viewer, None);
    let (snapshot, _) = scene_animation_sync(&mut viewer);
    assert_eq!(snapshot.animation_preset_states, 0);
    let add = CommandPayload::AddAnimationPreset {
        preset,
        name: "Rise".into(),
        phase: Phase::In,
        motion: Box::new(motion.clone()),
        index: None,
    };
    permission_denied(&mut viewer, "viewer-add", add.clone());

    let mut graphics = daemon.connect();
    graphics.handshake_as(Role::Graphics, None);
    scene_animation_sync(&mut graphics);
    graphics.send(&command("add", "add-key", add));
    assert_eq!(accepted_revision(&mut graphics, "add"), 1);
    let changed = EventPayload::AnimationPresetChanged(AnimationPresetChange::Set {
        index: 0,
        entry: entry.clone(),
    });
    assert_eq!(durable_event_at(&mut graphics, 1).payload, changed);
    assert_eq!(durable_event_at(&mut viewer, 1).payload, changed);

    graphics.send(&command(
        "apply",
        "apply-key",
        CommandPayload::ApplySceneAnimationUserPreset {
            input: input(4),
            base_revision: 0,
            layer: WireSceneLayerId::new(NonZeroU32::new(2).unwrap()),
            phase: Phase::In,
            preset,
            frames: 15,
        },
    ));
    assert_eq!(accepted_revision(&mut graphics, "apply"), 2);
    assert_eq!(
        durable_event_at(&mut graphics, 2).payload,
        EventPayload::SceneAnimationChanged {
            inputs: vec![input(4)],
            animation_revision: 1,
            clip: Box::new(fm_control::scene_clip_to_wire(&expected.animation.clip)),
        }
    );
    // An unknown preset is refused.
    graphics.send(&command(
        "unknown",
        "unknown-key",
        CommandPayload::ApplySceneAnimationUserPreset {
            input: input(4),
            base_revision: 1,
            layer: WireSceneLayerId::new(NonZeroU32::new(2).unwrap()),
            phase: Phase::In,
            preset: NonZeroU32::new(9).unwrap(),
            frames: 15,
        },
    ));
    assert!(matches!(
        graphics.next_result(),
        CommandResult::Rejected { id, .. } if id == "unknown"
    ));
    drop(graphics);
    drop(viewer);
    daemon.stop();

    for restart in ["recovered", "restarted"] {
        let daemon = Daemon::start_without_once(&project_path);
        let mut viewer = daemon.connect();
        viewer.handshake_as(Role::Viewer, None);
        let (snapshot, state) = scene_animation_sync(&mut viewer);
        assert_eq!(snapshot.animation_preset_states, 1, "{restart}");
        assert_eq!(state.animation_revision, 1, "{restart}");
        match viewer.receive() {
            WireMessage::AnimationPresetState(state) => {
                assert_eq!(state.revision, snapshot.revision, "{restart}");
                assert_eq!(state.entry, entry, "{restart}");
            }
            other => panic!("{restart}: expected animation_preset_state, got {other:?}"),
        }
        drop(viewer);
        daemon.stop();
        let stored = ProjectStore::new(&project_path).unwrap().load().unwrap();
        let library = stored.project().animation_presets();
        assert_eq!(library.len(), 1, "{restart}");
        assert_eq!(library.presets()[0].motion, motion, "{restart}");
        assert_eq!(
            stored.project().scene(scene_id(1)).unwrap().animation,
            expected.animation,
            "{restart}"
        );
    }
}

/// Joins as a viewer and reads the snapshot and the `cue_list_state`
/// records that complete it (Protocol 2.50).
fn cue_list_sync(
    daemon: &Daemon,
) -> (
    fm_protocol::SnapshotMessage,
    Vec<fm_protocol::CueListStateMessage>,
) {
    let mut client = daemon.connect();
    client.handshake_as(Role::Viewer, None);
    let snapshot = client.receive_snapshot();
    let mut lists = Vec::new();
    while lists.len() < usize::from(snapshot.cue_list_states) {
        match client.receive() {
            WireMessage::CueListState(state) => lists.push(state),
            WireMessage::Event(event) => panic!("event before the cue list states: {event:?}"),
            _ => {}
        }
    }
    (snapshot, lists)
}

/// RC-017 end to end through the daemon: a cue list edit is a durable
/// project edit; GO fires the standby cue's actions up to its wait on one
/// frame; the daemon cue clock (and only it) runs the rest exactly on the
/// due frame; a late joiner learns the lists from `cue_list_state`; and the
/// journal replays the same run after a restart.
#[test]
#[allow(clippy::too_many_lines)]
fn cue_clock_runs_waits_on_their_frames_and_survives_restart() {
    use fm_protocol::{
        CueListSpec, CueOperation, CuePendingStatus, CueRunStatus, TransitionFavoriteEffect,
        WireCue, WireCueAction,
    };

    fn run_event(client: &mut Client, revision: u64) -> fm_protocol::CueRunChange {
        match durable_event_at(client, revision).payload {
            EventPayload::CueRunChanged(change) => *change,
            other => panic!("expected cue_run_changed at {revision}, got {other:?}"),
        }
    }
    let cut = |input| WireCueAction::Take {
        input: Some(input),
        effect: TransitionFavoriteEffect::Cut,
        duration_frames: 0,
    };

    let directory = TestDirectory::new("cue-clock");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let store = ProjectStore::new(&project_path).unwrap();
    let daemon = Daemon::start_without_once(&project_path);

    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    let snapshot = admin.receive_snapshot();
    assert_eq!(snapshot.cue_list_states, 0);

    let spec = CueListSpec {
        name: "Show".into(),
        cues: vec![
            WireCue {
                id: 10,
                name: "Open".into(),
                auto_follow: false,
                actions: vec![
                    cut(fm_types::InputTarget::Fixed(input(2))),
                    WireCueAction::Wait { frames: 10 },
                    cut(fm_types::InputTarget::Fixed(input(1))),
                ],
            },
            WireCue {
                id: 20,
                name: "Close".into(),
                auto_follow: false,
                actions: vec![cut(fm_types::InputTarget::Fixed(input(2)))],
            },
        ],
    };
    admin.send(&command(
        "set-cues",
        "set-cues-key",
        CommandPayload::SetCueList {
            list: 7,
            spec: Box::new(spec.clone()),
            position: None,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "set-cues"), 1);
    match durable_event_at(&mut admin, 1).payload {
        EventPayload::CueListChanged(list) => {
            assert_eq!((list.id, &list.spec), (7, &spec));
            assert_eq!(list.state.standby, Some(10));
        }
        other => panic!("expected cue_list_changed, got {other:?}"),
    }

    // Only the daemon's clock may advance a cue.
    admin.send(&command(
        "client-advance",
        "client-advance-key",
        CommandPayload::CueAdvance { list: 7, frame: 20 },
    ));
    assert!(matches!(
        admin.next_result(),
        CommandResult::Rejected { code, current_revision: 1, .. } if code == "unavailable"
    ));

    let fired_at = Instant::now();
    admin.send(&command(
        "go",
        "go-key",
        CommandPayload::CueControl {
            list: 7,
            operation: CueOperation::Go {
                cue: None,
                targets: fm_protocol::WireTargetBindings::default(),
            },
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "go"), 2);
    let go = run_event(&mut admin, 2);
    assert_eq!((go.list, go.fired.as_slice()), (7, [10].as_slice()));
    assert_eq!(go.program, input(2));
    let due = go.frame + 10;
    assert_eq!(
        go.state,
        CueRunStatus {
            standby: Some(20),
            live: Some(10),
            pending: Some(CuePendingStatus {
                cue: 10,
                action: 2,
                due_frame: due,
            }),
            played: vec![10],
            fault: None,
            armed: None,
            targets: None,
        }
    );

    // The clock runs the rest of the cue on exactly its due frame, paced by
    // wall time (25 fps).
    let advance = run_event(&mut admin, 3);
    assert!(
        fired_at.elapsed() >= Duration::from_millis(300),
        "the wait ended after {:?}",
        fired_at.elapsed()
    );
    assert_eq!((advance.frame, advance.program), (due, input(1)));
    assert_eq!(advance.fired, Vec::<u64>::new());
    assert_eq!(advance.state.pending, None);
    assert_eq!(advance.state.standby, Some(20));

    let (late, lists) = cue_list_sync(&daemon);
    assert_eq!((late.revision, late.cue_list_states), (3, 1));
    assert_eq!(lists[0].revision, 3);
    assert_eq!((lists[0].list.id, &lists[0].list.spec), (7, &spec));
    assert_eq!(lists[0].list.state, advance.state);
    drop(admin);
    daemon.stop();

    // GO and the clock's advance are journaled like any command, so replay
    // reproduces the same run.
    assert_eq!(store.scan_journal().unwrap().batches().len(), 3);
    let daemon = Daemon::start(&project_path);
    let (recovered, lists) = cue_list_sync(&daemon);
    assert_eq!(recovered.revision, 3);
    assert_eq!(recovered.desired_program, input(1));
    assert_eq!(lists[0].list.state, advance.state);
    daemon.wait_success();

    let checkpointed = store.load().unwrap();
    assert_eq!(checkpointed.position().revision, 3);
    let lists = checkpointed.project().cue_lists();
    assert_eq!(lists.len(), 1);
    assert_eq!((lists[0].id, lists[0].name.as_str()), (7, "Show"));
    assert_eq!(lists[0].state.standby, Some(20));
}

/// Protocol 2.64, schema 58, end to end through the daemon: `cue_arm`
/// arms the standby cue without firing it, the daemon's cue clock fires it
/// on exactly its due frame once wall time reaches it, an armed GO is saved
/// with the project and journal so a restarted daemon still holds it on the
/// same engine frame, and `cue_disarm` drops it.
#[test]
#[allow(clippy::too_many_lines)]
fn an_armed_go_fires_on_the_clock_and_survives_restart() {
    use fm_protocol::{
        CueArmedStatus, CueListSpec, CueOperation, TransitionFavoriteEffect, WireCue, WireCueAction,
    };

    fn run_event(client: &mut Client, revision: u64) -> fm_protocol::CueRunChange {
        match durable_event_at(client, revision).payload {
            EventPayload::CueRunChanged(change) => *change,
            other => panic!("expected cue_run_changed at {revision}, got {other:?}"),
        }
    }
    let cut = |input| WireCueAction::Take {
        input: Some(input),
        effect: TransitionFavoriteEffect::Cut,
        duration_frames: 0,
    };
    let control = |id: &str, operation| {
        command(
            id,
            &format!("{id}-key"),
            CommandPayload::CueControl { list: 7, operation },
        )
    };

    let directory = TestDirectory::new("cue-arm");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    let spec = CueListSpec {
        name: "Show".into(),
        cues: vec![
            WireCue {
                id: 10,
                name: "Open".into(),
                auto_follow: false,
                actions: vec![cut(fm_types::InputTarget::Fixed(input(2)))],
            },
            WireCue {
                id: 20,
                name: "Close".into(),
                auto_follow: false,
                actions: vec![cut(fm_types::InputTarget::Fixed(input(1)))],
            },
        ],
    };
    admin.send(&command(
        "set-cues",
        "set-cues-key",
        CommandPayload::SetCueList {
            list: 7,
            spec: Box::new(spec),
            position: None,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "set-cues"), 1);

    // 400 ms at 25 fps: the standby cue fires ten frames after arming.
    let armed_at = Instant::now();
    admin.send(&control(
        "arm",
        CueOperation::Arm {
            cue: None,
            in_ms: 400,
            targets: fm_protocol::WireTargetBindings::default(),
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "arm"), 2);
    let arm = run_event(&mut admin, 2);
    let due = arm.frame + 10;
    assert_eq!(arm.fired, Vec::<u64>::new());
    assert_eq!(arm.program, input(1), "arming fires nothing");
    assert_eq!(
        arm.state.armed,
        Some(CueArmedStatus {
            cue: 10,
            due_frame: due,
            targets: None,
        })
    );
    let fired = run_event(&mut admin, 3);
    assert!(
        armed_at.elapsed() >= Duration::from_millis(300),
        "the armed GO fired after {:?}",
        armed_at.elapsed()
    );
    assert_eq!((fired.frame, fired.program), (due, input(2)));
    assert_eq!(fired.fired, vec![10]);
    assert_eq!(fired.state.armed, None);
    assert_eq!(fired.state.standby, Some(20));

    // A GO armed a minute ahead is saved and journaled.
    admin.send(&control(
        "arm-later",
        CueOperation::Arm {
            cue: Some(20),
            in_ms: 60_000,
            targets: fm_protocol::WireTargetBindings::default(),
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "arm-later"), 4);
    let later = run_event(&mut admin, 4).state.armed.expect("armed");
    assert_eq!(later.cue, 20);
    drop(admin);
    daemon.stop();

    let daemon = Daemon::start_without_once(&project_path);
    let (recovered, lists) = cue_list_sync(&daemon);
    assert_eq!(recovered.revision, 4);
    assert_eq!(recovered.desired_program, input(2));
    assert_eq!(lists[0].list.state.armed, Some(later));
    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    admin.send(&control("disarm", CueOperation::Disarm));
    assert_eq!(accepted_revision(&mut admin, "disarm"), 5);
    let disarmed = run_event(&mut admin, 5);
    assert_eq!(disarmed.state.armed, None);
    assert_eq!(disarmed.program, input(2), "disarming fires nothing");
    drop(admin);
    daemon.stop();
    let daemon = Daemon::start_without_once(&project_path);
    let (recovered, lists) = cue_list_sync(&daemon);
    assert_eq!(recovered.revision, 5);
    assert_eq!(lists[0].list.state.armed, None);
    daemon.stop();
}

/// RC-017 on the simulated daemon: a client's cue control mid-wait catches
/// the engine up to the show's wall-clock frame, as playlist controls do, so
/// a Stop and the next GO land where the show is rather than right after the
/// waiting cue fired; a late joiner's `cue_list_state` reads that frame too.
/// Journal replay reproduces the run after a restart.
#[test]
#[allow(clippy::too_many_lines)]
fn simulated_cue_controls_catch_up_to_wall_clock_time() {
    use fm_protocol::{
        CueListSpec, CueOperation, TransitionFavoriteEffect, WireCue, WireCueAction,
    };

    fn run_event(client: &mut Client, revision: u64) -> fm_protocol::CueRunChange {
        match durable_event_at(client, revision).payload {
            EventPayload::CueRunChanged(change) => *change,
            other => panic!("expected cue_run_changed at {revision}, got {other:?}"),
        }
    }
    let cut = |input| WireCueAction::Take {
        input: Some(input),
        effect: TransitionFavoriteEffect::Cut,
        duration_frames: 0,
    };
    let control = |operation| CommandPayload::CueControl { list: 7, operation };

    let directory = TestDirectory::new("cue-catch-up");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    admin.send(&command(
        "set-cues",
        "set-cues-key",
        CommandPayload::SetCueList {
            list: 7,
            spec: Box::new(CueListSpec {
                name: "Show".into(),
                cues: vec![
                    WireCue {
                        id: 10,
                        name: "Open".into(),
                        auto_follow: false,
                        // 20 s at 25 fps: far longer than this test waits.
                        actions: vec![
                            cut(fm_types::InputTarget::Fixed(input(2))),
                            WireCueAction::Wait { frames: 500 },
                            cut(fm_types::InputTarget::Fixed(input(1))),
                        ],
                    },
                    WireCue {
                        id: 20,
                        name: "Close".into(),
                        auto_follow: false,
                        actions: vec![cut(fm_types::InputTarget::Fixed(input(1)))],
                    },
                ],
            }),
            position: None,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "set-cues"), 1);

    admin.send(&command(
        "go",
        "go-key",
        control(CueOperation::Go {
            cue: None,
            targets: fm_protocol::WireTargetBindings::default(),
        }),
    ));
    assert_eq!(accepted_revision(&mut admin, "go"), 2);
    let go = run_event(&mut admin, 2);
    std::thread::sleep(Duration::from_millis(1_200));

    // A late joiner reads the waiting list at the show's wall-clock frame.
    let (_, lists) = cue_list_sync(&daemon);
    assert!(
        lists[0].frame >= go.frame + 25,
        "cue_list_state frame {} trails the show (GO at {})",
        lists[0].frame,
        go.frame
    );

    // Stop lands on the show's frame, about 30 frames after the GO.
    admin.send(&command("stop", "stop-key", control(CueOperation::Stop)));
    assert_eq!(accepted_revision(&mut admin, "stop"), 3);
    let stop = run_event(&mut admin, 3);
    assert!(
        stop.frame >= go.frame + 25 && stop.frame < go.frame + 500,
        "Stop ran at frame {} after a GO at frame {}",
        stop.frame,
        go.frame
    );
    assert_eq!(stop.state.pending, None);
    assert_eq!(stop.program, input(2));

    // With nothing waiting, the next GO runs at once on the next frame.
    admin.send(&command(
        "go-close",
        "go-close-key",
        control(CueOperation::Go {
            cue: None,
            targets: fm_protocol::WireTargetBindings::default(),
        }),
    ));
    assert_eq!(accepted_revision(&mut admin, "go-close"), 4);
    let close = run_event(&mut admin, 4);
    assert_eq!(close.fired, vec![20]);
    assert_eq!(close.program, input(1));
    assert!(close.frame > stop.frame);
    drop(admin);
    daemon.stop();

    // Replay ticks the same catch-up frames before the Stop.
    let daemon = Daemon::start(&project_path);
    let (recovered, lists) = cue_list_sync(&daemon);
    assert_eq!(recovered.revision, 4);
    assert_eq!(recovered.desired_program, input(1));
    assert_eq!(lists[0].list.state, close.state);
    daemon.wait_success();
}

/// Joins as a viewer and reads the snapshot and the `script_state` records
/// that complete it (Protocol 2.58).
fn script_sync(
    daemon: &Daemon,
) -> (
    fm_protocol::SnapshotMessage,
    Vec<fm_protocol::ScriptStateMessage>,
) {
    let mut client = daemon.connect();
    client.handshake_as(Role::Viewer, None);
    let snapshot = client.receive_snapshot();
    let mut scripts = Vec::new();
    while scripts.len() < usize::from(snapshot.script_states) {
        match client.receive() {
            WireMessage::ScriptState(state) => scripts.push(state),
            WireMessage::Event(event) => panic!("event before the script states: {event:?}"),
            _ => {}
        }
    }
    (snapshot, scripts)
}

/// RC-011 end to end through the daemon: a script edit is a durable
/// project edit; a run applies its actions as one durable change and
/// publishes `script_ran`; a run that stops early is refused with the line
/// and column and changes nothing; a late joiner learns the scripts from
/// `script_state`; and the scripts are saved with the project.
#[test]
#[allow(clippy::too_many_lines)]
fn scripts_run_through_the_daemon_and_persist_with_the_project() {
    use fm_command::{RefusalReason, ScriptFailureKind};
    use fm_protocol::ScriptSpec;

    let set = |script: u64, name: &str, source: &str| CommandPayload::SetScript {
        script,
        spec: Box::new(ScriptSpec {
            name: name.into(),
            source: source.into(),
        }),
        position: None,
    };
    let directory = TestDirectory::new("scripts");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    let snapshot = admin.receive_snapshot();
    assert_eq!(snapshot.script_states, 0);

    admin.send(&command(
        "set-take",
        "set-take-key",
        set(1, "Take two", "preview 2\ncut\n"),
    ));
    assert_eq!(accepted_revision(&mut admin, "set-take"), 1);
    match durable_event_at(&mut admin, 1).payload {
        EventPayload::ScriptChanged(script) => {
            assert_eq!((script.id, script.spec.name.as_str()), (1, "Take two"));
        }
        other => panic!("expected script_changed, got {other:?}"),
    }

    admin.send(&command(
        "run-take",
        "run-take-key",
        CommandPayload::RunScript { script: 1 },
    ));
    assert_eq!(accepted_revision(&mut admin, "run-take"), 2);
    match durable_event_at(&mut admin, 2).payload {
        EventPayload::ScriptRan(change) => {
            assert_eq!((change.script, change.actions), (1, 2));
            assert_eq!(change.program, input(2));
        }
        other => panic!("expected script_ran, got {other:?}"),
    }

    // Two takes on one frame: the second is refused, and the first with it.
    admin.send(&command(
        "set-twice",
        "set-twice-key",
        set(2, "Twice", "cut 1\ncut 2\n"),
    ));
    assert_eq!(accepted_revision(&mut admin, "set-twice"), 3);
    admin.send(&command(
        "run-twice",
        "run-twice-key",
        CommandPayload::RunScript { script: 2 },
    ));
    match admin.next_result() {
        CommandResult::Rejected {
            id,
            code,
            reason,
            current_revision,
            ..
        } => {
            assert_eq!((id.as_str(), code.as_str()), ("run-twice", "conflict"));
            assert_eq!(current_revision, 3);
            assert_eq!(
                reason,
                Some(RefusalReason::ScriptFailed {
                    failure: ScriptFailureKind::Refused,
                    line: 2,
                    column: 1,
                })
            );
        }
        other @ CommandResult::Accepted { .. } => {
            panic!("expected run-twice to be refused, got {other:?}")
        }
    }

    let (snapshot, scripts) = script_sync(&daemon);
    assert_eq!(snapshot.revision, 3);
    assert_eq!(snapshot.desired_program, input(2));
    assert_eq!(
        scripts
            .iter()
            .map(|state| (state.revision, state.script.id))
            .collect::<Vec<_>>(),
        [(3, 1), (3, 2)]
    );
    drop(admin);
    daemon.stop();

    // The restarted daemon recovers the scripts from its journal and
    // checkpoints them into the project.
    let daemon = Daemon::start_without_once(&project_path);
    let (_, recovered) = script_sync(&daemon);
    assert_eq!(recovered, scripts);
    daemon.stop();
    let stored = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(
        stored
            .project()
            .scripts()
            .iter()
            .map(|script| (script.id, script.name.as_str(), script.source.as_str()))
            .collect::<Vec<_>>(),
        [
            (1, "Take two", "preview 2\ncut\n"),
            (2, "Twice", "cut 1\ncut 2\n")
        ]
    );
}

/// RC-011, Protocol 2.62, end to end through the daemon: a run that waits
/// publishes its waiting state; the daemon clock resumes the next part on
/// its due frame (reading the show as it is then); a late joiner reads the
/// run from `script_state`; a restart resumes the waiting run with the
/// same due frame; and `script_stop` ends it with `script_run_changed`.
#[test]
#[allow(clippy::too_many_lines)]
fn a_waiting_script_resumes_on_the_clock_survives_restart_and_stops() {
    use fm_protocol::{RefusalReason, ScriptRunStatus, ScriptSpec};

    fn ran_event(client: &mut Client, revision: u64) -> fm_protocol::ScriptRunChange {
        match durable_event_at(client, revision).payload {
            EventPayload::ScriptRan(change) => *change,
            other => panic!("expected script_ran at {revision}, got {other:?}"),
        }
    }

    let directory = TestDirectory::new("script-waits");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    admin.send(&command(
        "set",
        "set-key",
        CommandPayload::SetScript {
            script: 1,
            spec: Box::new(ScriptSpec {
                name: "Parts".into(),
                source: "cut 2\nwait 10\ncut 1\nwait 5000\ncut 2\n".into(),
            }),
            position: None,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "set"), 1);

    let fired_at = Instant::now();
    admin.send(&command(
        "run",
        "run-key",
        CommandPayload::RunScript { script: 1 },
    ));
    assert_eq!(accepted_revision(&mut admin, "run"), 2);
    let first = ran_event(&mut admin, 2);
    assert_eq!((first.actions, first.program), (1, input(2)));
    let due = first.frame + 10;
    assert_eq!(
        first.run,
        ScriptRunStatus::Waiting {
            run: 1,
            started_frame: first.frame,
            due_frame: due,
            waits: 1,
            wait_frames: 10,
            line: 2,
        }
    );
    // One run of a script at a time.
    admin.send(&command(
        "again",
        "again-key",
        CommandPayload::RunScript { script: 1 },
    ));
    match admin.next_result() {
        CommandResult::Rejected { reason, .. } => {
            assert_eq!(reason, Some(RefusalReason::ScriptRunning { script: 1 }));
        }
        other @ CommandResult::Accepted { .. } => panic!("expected a refusal, got {other:?}"),
    }

    // The clock runs the next part on exactly its due frame (25 fps).
    let second = ran_event(&mut admin, 3);
    assert!(
        fired_at.elapsed() >= Duration::from_millis(300),
        "the wait ended after {:?}",
        fired_at.elapsed()
    );
    assert_eq!((second.frame, second.program), (due, input(1)));
    let waiting = ScriptRunStatus::Waiting {
        run: 1,
        started_frame: first.frame,
        due_frame: due + 5000,
        waits: 2,
        wait_frames: 5010,
        line: 4,
    };
    assert_eq!(second.run, waiting);
    let (late, scripts) = script_sync(&daemon);
    assert_eq!(late.revision, 3);
    assert_eq!(scripts[0].run, waiting);
    drop(admin);
    daemon.stop();

    // The run is saved with the show: the restarted daemon still waits for
    // the same frame, and `script_stop` ends the run.
    let daemon = Daemon::start_without_once(&project_path);
    let (recovered, scripts) = script_sync(&daemon);
    assert_eq!(recovered.revision, 3);
    assert_eq!(recovered.desired_program, input(1));
    assert_eq!(scripts[0].run, waiting);
    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    admin.send(&command(
        "stop",
        "stop-key",
        CommandPayload::StopScript { runs: vec![1] },
    ));
    assert_eq!(accepted_revision(&mut admin, "stop"), 4);
    match durable_event_at(&mut admin, 4).payload {
        EventPayload::ScriptRunChanged { script, run, .. } => {
            assert_eq!((script, run), (1, ScriptRunStatus::Idle));
        }
        other => panic!("expected script_run_changed, got {other:?}"),
    }
    admin.send(&command(
        "stop-again",
        "stop-again-key",
        CommandPayload::StopScript { runs: Vec::new() },
    ));
    assert!(matches!(
        admin.next_result(),
        CommandResult::Rejected { code, current_revision: 4, .. } if code == "conflict"
    ));
    let (_, scripts) = script_sync(&daemon);
    assert_eq!(scripts[0].run, ScriptRunStatus::Idle);
    drop(admin);
    daemon.stop();

    // The stop is journaled; recovery checkpoints the idle run slot.
    let daemon = Daemon::start_without_once(&project_path);
    let (recovered, scripts) = script_sync(&daemon);
    assert_eq!(recovered.revision, 4);
    assert_eq!(scripts[0].run, ScriptRunStatus::Idle);
    daemon.stop();
    let stored = ProjectStore::new(&project_path).unwrap().load().unwrap();
    assert_eq!(
        stored.project().script_run(),
        &fm_model::ScriptRunState {
            last_run: 1,
            ..fm_model::ScriptRunState::default()
        }
    );
}

/// Protocol 2.69, end to end through the simulated daemon: two scripts'
/// runs wait at once, each with its own id; the clock resumes their parts
/// interleaved, each on its own due frame; a late joiner reads both runs;
/// a SIGKILL and journal replay restore both exactly (the same ids, due
/// frames, and wait lines); a stop of one run leaves the other; a stop of
/// every run idles the rest with `script_runs_stopped`.
#[test]
#[allow(clippy::too_many_lines)]
fn two_waiting_scripts_interleave_replay_and_stop_one_or_all() {
    use fm_protocol::{ScriptRunStatus, ScriptSpec};

    fn ran_event(client: &mut Client, revision: u64) -> fm_protocol::ScriptRunChange {
        match durable_event_at(client, revision).payload {
            EventPayload::ScriptRan(change) => *change,
            other => panic!("expected script_ran at {revision}, got {other:?}"),
        }
    }

    let directory = TestDirectory::new("script-concurrent");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);
    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    for (id, name, source) in [
        (1, "Timer", "cut 2\nwait 30\ncut 1\nwait 5000\ncut 2\n"),
        (2, "Score", "wait 5\nmute 1\nwait 6000\nmute 2\n"),
    ] {
        admin.send(&command(
            &format!("set-{id}"),
            &format!("set-{id}-key"),
            CommandPayload::SetScript {
                script: id,
                spec: Box::new(ScriptSpec {
                    name: name.into(),
                    source: source.into(),
                }),
                position: None,
            },
        ));
        assert_eq!(accepted_revision(&mut admin, &format!("set-{id}")), id);
    }
    admin.send(&command(
        "run-1",
        "run-1-key",
        CommandPayload::RunScript { script: 1 },
    ));
    assert_eq!(accepted_revision(&mut admin, "run-1"), 3);
    let timer = ran_event(&mut admin, 3);
    admin.send(&command(
        "run-2",
        "run-2-key",
        CommandPayload::RunScript { script: 2 },
    ));
    assert_eq!(accepted_revision(&mut admin, "run-2"), 4);
    let score = ran_event(&mut admin, 4);
    assert!(matches!(
        timer.run,
        ScriptRunStatus::Waiting {
            run: 1,
            line: 2,
            ..
        }
    ));
    assert!(matches!(
        score.run,
        ScriptRunStatus::Waiting {
            run: 2,
            line: 1,
            ..
        }
    ));

    // The clock resumes the score first (its wait is shorter), then the
    // timer, each on its own due frame.
    let first = ran_event(&mut admin, 5);
    let second = ran_event(&mut admin, 6);
    assert_eq!((first.script, first.frame), (2, score.frame + 5));
    assert_eq!((second.script, second.frame), (1, timer.frame + 30));
    assert_eq!(second.program, input(1));
    let score_waiting = ScriptRunStatus::Waiting {
        run: 2,
        started_frame: score.frame,
        due_frame: score.frame + 6005,
        waits: 2,
        wait_frames: 6005,
        line: 3,
    };
    let timer_waiting = ScriptRunStatus::Waiting {
        run: 1,
        started_frame: timer.frame,
        due_frame: timer.frame + 5030,
        waits: 2,
        wait_frames: 5030,
        line: 4,
    };
    assert_eq!(first.run, score_waiting);
    assert_eq!(second.run, timer_waiting);
    let (late, scripts) = script_sync(&daemon);
    assert_eq!(late.revision, 6);
    let runs = |scripts: &[fm_protocol::ScriptStateMessage]| {
        scripts
            .iter()
            .map(|state| (state.script.id, state.run.clone()))
            .collect::<Vec<_>>()
    };
    let both = vec![(1, timer_waiting.clone()), (2, score_waiting.clone())];
    assert_eq!(runs(&scripts), both);
    drop(admin);
    // Killed, not stopped: the runs live only in the journal.
    daemon.stop();

    let daemon = Daemon::start_without_once(&project_path);
    let (recovered, scripts) = script_sync(&daemon);
    assert_eq!(recovered.revision, 6);
    assert_eq!(recovered.desired_program, input(1));
    assert_eq!(runs(&scripts), both);
    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    // A second run of a waiting script is refused; stopping one run leaves
    // the other waiting.
    admin.send(&command(
        "again",
        "again-key",
        CommandPayload::RunScript { script: 2 },
    ));
    assert!(matches!(
        admin.next_result(),
        CommandResult::Rejected {
            reason: Some(fm_protocol::RefusalReason::ScriptRunning { script: 2 }),
            ..
        }
    ));
    admin.send(&command(
        "stop-2",
        "stop-2-key",
        CommandPayload::StopScript { runs: vec![2] },
    ));
    assert_eq!(accepted_revision(&mut admin, "stop-2"), 7);
    match durable_event_at(&mut admin, 7).payload {
        EventPayload::ScriptRunChanged { script, run, .. } => {
            assert_eq!((script, run), (2, ScriptRunStatus::Idle));
        }
        other => panic!("expected script_run_changed, got {other:?}"),
    }
    let (_, scripts) = script_sync(&daemon);
    assert_eq!(
        runs(&scripts),
        vec![(1, timer_waiting), (2, ScriptRunStatus::Idle)]
    );
    admin.send(&command(
        "stop-all",
        "stop-all-key",
        CommandPayload::StopScript { runs: Vec::new() },
    ));
    assert_eq!(accepted_revision(&mut admin, "stop-all"), 8);
    match durable_event_at(&mut admin, 8).payload {
        EventPayload::ScriptRunsStopped { scripts, .. } => assert_eq!(scripts, vec![1]),
        other => panic!("expected script_runs_stopped, got {other:?}"),
    }
    drop(admin);
    daemon.stop();

    let daemon = Daemon::start_without_once(&project_path);
    let (recovered, scripts) = script_sync(&daemon);
    assert_eq!(recovered.revision, 8);
    assert!(
        scripts
            .iter()
            .all(|state| state.run == ScriptRunStatus::Idle)
    );
    daemon.stop();
}

/// Protocol 2.63, end to end through the daemon: a part refused after a
/// wait reaches a connected client with the refused action's typed reason
/// and message on `script_run_changed`, a late joiner reads the same from
/// `script_state`, and the fault survives a restart (schema 57).
#[test]
fn a_deferred_script_failure_reaches_clients_with_its_reason() {
    use fm_protocol::{FaultDetail, RefusalReason, ScriptFailureKind, ScriptRunStatus, ScriptSpec};

    let directory = TestDirectory::new("script-deferred-fault");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();
    // Input 2 is not a title: the second part's `title_off` is refused.
    admin.send(&command(
        "set",
        "set-key",
        CommandPayload::SetScript {
            script: 1,
            spec: Box::new(ScriptSpec {
                name: "Late".into(),
                source: "cut 2\nwait 5\ntitle_off 2\n".into(),
            }),
            position: None,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "set"), 1);
    admin.send(&command(
        "run",
        "run-key",
        CommandPayload::RunScript { script: 1 },
    ));
    assert_eq!(accepted_revision(&mut admin, "run"), 2);
    // The first part cut to input number 2, which the second part names.
    let (started, second) = match durable_event_at(&mut admin, 2).payload {
        EventPayload::ScriptRan(change) => (change.frame, change.program),
        other => panic!("expected script_ran, got {other:?}"),
    };
    let id = second.get().get();

    let faulted = ScriptRunStatus::Faulted {
        run: 1,
        frame: started + 5,
        failure: ScriptFailureKind::Refused,
        line: 3,
        column: 1,
        detail: FaultDetail {
            reason: Some(RefusalReason::UnknownId {
                kind: fm_protocol::IdKind::Title,
                id,
            }),
            message: format!("the script names input {id}, which is not a title"),
        },
    };
    match durable_event_at(&mut admin, 3).payload {
        EventPayload::ScriptRunChanged { script, run, .. } => {
            assert_eq!((script, run), (1, faulted.clone()));
        }
        other => panic!("expected script_run_changed, got {other:?}"),
    }
    let (late, scripts) = script_sync(&daemon);
    assert_eq!(late.revision, 3);
    assert_eq!(late.desired_program, second);
    assert_eq!(scripts[0].run, faulted);
    drop(admin);
    daemon.stop();

    let daemon = Daemon::start_without_once(&project_path);
    let (recovered, scripts) = script_sync(&daemon);
    assert_eq!(recovered.revision, 3);
    assert_eq!(scripts[0].run, faulted);
    daemon.stop();
}

/// Protocol 2.59: a simulated daemon sends a subscribed Studio session a
/// thumbnail of every simulated input, fitted inside 160x90; an Integration
/// session is told the feed is unavailable.
#[test]
fn simulated_studio_peer_receives_input_thumbnails_once_subscribed() {
    use fm_protocol::{InputThumbnailSubscription, MonitorFrameOrigin, decode_input_thumbnail};

    let directory = TestDirectory::new("simulated-input-thumbnails");
    let project_path = directory.project_path();
    create_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut integration = daemon.connect();
    integration.handshake(None);
    integration.receive_snapshot();
    integration.send(&WireMessage::InputThumbnailSubscription(
        InputThumbnailSubscription { enabled: true },
    ));
    receive_within(
        &mut integration,
        Duration::from_secs(5),
        "the unavailable error",
        |message| match message {
            WireMessage::Error(error) => {
                assert_eq!(error.error.code, "input_thumbnails_unavailable");
                Some(())
            }
            WireMessage::InputThumbnail(_) => panic!("an Integration peer got a thumbnail"),
            _ => None,
        },
    );
    drop(integration);

    let mut studio = daemon.connect();
    studio
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    studio.send(&WireMessage::HandshakeRequest(HandshakeRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        build: "process-test".into(),
        client_type: ClientType::Studio,
        desired_role: Role::Operator,
        resume_cursor: None,
    }));
    assert!(matches!(
        studio.receive(),
        WireMessage::HandshakeResponse(_)
    ));
    studio.receive_snapshot();
    studio.send(&WireMessage::InputThumbnailSubscription(
        InputThumbnailSubscription { enabled: true },
    ));
    let mut seen = std::collections::BTreeMap::new();
    while seen.len() < 3 {
        let thumbnail = receive_within(
            &mut studio,
            Duration::from_secs(10),
            "input thumbnails",
            |message| match message {
                WireMessage::InputThumbnail(thumbnail) => Some(thumbnail),
                _ => None,
            },
        );
        assert_eq!(thumbnail.origin, MonitorFrameOrigin::Simulated);
        assert_eq!((thumbnail.width, thumbnail.height), (160, 90));
        let image = decode_input_thumbnail(&thumbnail).unwrap();
        seen.insert(thumbnail.input, image);
    }
    assert_eq!(&seen[&input(1)].rgba[..4], &[12, 34, 56, 255]);
    assert_eq!(&seen[&input(3)].rgba[..4], &[210, 90, 30, 255]);
}

/// RC-011/RC-017, Protocol 2.61, end to end through the daemon: a cue's
/// `cue_run_changed` names every script step it ran, the GO's on the GO's
/// event and a deferred one on the clock's advance, with the counts a
/// direct `script_ran` of the same script reports.
#[test]
#[allow(clippy::too_many_lines)]
fn cue_runs_report_the_scripts_they_ran_through_the_daemon() {
    use fm_protocol::{
        CueListSpec, CueOperation, CueScriptRun, ScriptSpec, WireCue, WireCueAction,
    };

    let set = |script: u64, source: &str| CommandPayload::SetScript {
        script,
        spec: Box::new(ScriptSpec {
            name: format!("Script {script}"),
            source: source.into(),
        }),
        position: None,
    };
    let run_event =
        |client: &mut Client, revision: u64| match durable_event_at(client, revision).payload {
            EventPayload::CueRunChanged(change) => *change,
            other => panic!("expected cue_run_changed at {revision}, got {other:?}"),
        };
    let directory = TestDirectory::new("cue-scripts");
    let project_path = directory.project_path();
    create_rename_project(&project_path);
    let daemon = Daemon::start_without_once(&project_path);

    let mut admin = daemon.connect();
    admin
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    admin.handshake_as(Role::Admin, None);
    admin.receive_snapshot();

    admin.send(&command("set-1", "set-1-key", set(1, "preview 2\ncut\n")));
    assert_eq!(accepted_revision(&mut admin, "set-1"), 1);
    admin.send(&command(
        "set-2",
        "set-2-key",
        set(
            2,
            "let n = 0\nwhile n < 3\n  let n = n + 1\nend\npreview 1\ncut\n",
        ),
    ));
    assert_eq!(accepted_revision(&mut admin, "set-2"), 2);
    admin.send(&command(
        "set-cues",
        "set-cues-key",
        CommandPayload::SetCueList {
            list: 7,
            spec: Box::new(CueListSpec {
                name: "Show".into(),
                cues: vec![WireCue {
                    id: 10,
                    name: "Open".into(),
                    auto_follow: false,
                    actions: vec![
                        WireCueAction::RunScript { script: 1 },
                        WireCueAction::Wait { frames: 5 },
                        WireCueAction::RunScript { script: 2 },
                    ],
                }],
            }),
            position: None,
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "set-cues"), 3);

    admin.send(&command(
        "go",
        "go-key",
        CommandPayload::CueControl {
            list: 7,
            operation: CueOperation::Go {
                cue: None,
                targets: fm_protocol::WireTargetBindings::default(),
            },
        },
    ));
    assert_eq!(accepted_revision(&mut admin, "go"), 4);
    let go = run_event(&mut admin, 4);
    assert_eq!(go.program, input(2));
    let advance = run_event(&mut admin, 5);
    assert_eq!((advance.frame, advance.program), (go.frame + 5, input(1)));

    // Direct runs of the same scripts on the same shows report the same
    // counts.
    let mut direct = |id: &str, script: u64, revision: u64| {
        admin.send(&command(
            id,
            &format!("{id}-key"),
            CommandPayload::RunScript { script },
        ));
        assert_eq!(accepted_revision(&mut admin, id), revision);
        match durable_event_at(&mut admin, revision).payload {
            EventPayload::ScriptRan(change) => CueScriptRun {
                script: change.script,
                actions: change.actions,
                instructions: change.instructions,
            },
            other => panic!("expected script_ran, got {other:?}"),
        }
    };
    let first = direct("run-1", 1, 6);
    let second = direct("run-2", 2, 7);
    assert_eq!(go.scripts, vec![first]);
    assert_eq!(advance.scripts, vec![second]);
    assert_eq!((first.actions, second.actions), (2, 2));
    assert!(second.instructions > first.instructions, "{second:?}");
    drop(admin);
    daemon.stop();
}
