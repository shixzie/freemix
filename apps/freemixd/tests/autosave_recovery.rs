//! RC-012 (Protocol 2.188): the daemon writes rotating autosave generations
//! on its timer, restores an unusable manifest from the newest usable
//! generation, and reports both through `project_recovery_status`.

use std::{
    fs,
    io::{BufRead, BufReader, Read},
    net::SocketAddr,
    num::NonZeroU128,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use fm_client::{Client, ClientConfig, SessionEvent, TcpSession};
use fm_model::{
    Input, InputKind, MainMix, Project, ProjectSettings, SimulatedAudio, SimulatedInput,
    SimulatedVideo, SolidColor,
};
use fm_persistence::{ProjectPosition, ProjectStore, RuntimeRouting, StoredProject};
use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, ClientType, CommandPayload, CommandResult, ProjectBundleOperation,
    ProjectBundleOutcome, ProjectBundleRequest, ProjectBundleResponse, ProjectRecoveryOperation,
    ProjectRecoveryRequest, ProjectRecoveryResponse, ProjectRecoveryStatusMessage, Role,
    WireInputId,
};
use fm_types::{
    AudioFormat, ChannelLayout, ColorMetadata, FrameRate, InputId, PixelFormat, ProjectId,
    SampleFormat, SampleRate, ScanMode, VideoDimensions, VideoFormat,
};
use freemixd::ReadinessRecord;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const WAIT: Duration = Duration::from_secs(15);

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn wire_input(value: u128) -> WireInputId {
    WireInputId::from_domain(input(value))
}

fn save_project(path: &Path, name: &str) {
    let frame_rate = FrameRate::new(25, 1).unwrap();
    let mut project = Project::new(
        ProjectId::new(NonZeroU128::new(57).unwrap()),
        name,
        ProjectSettings {
            frame_rate,
            video: VideoFormat {
                dimensions: VideoDimensions::new(320, 180).unwrap(),
                frame_rate,
                pixel_format: PixelFormat::Rgba8,
                scan: ScanMode::Progressive,
                color: ColorMetadata::default(),
            },
            audio: AudioFormat {
                sample_rate: SampleRate::new(48_000).unwrap(),
                sample_format: SampleFormat::F32,
                channels: ChannelLayout::stereo(),
            },
        },
    );
    project.add_input(Input {
        id: input(1),
        name: "Tone".into(),
        kind: InputKind::Simulated(SimulatedInput::new(
            SimulatedVideo::Solid(SolidColor::new(20, 40, 220, 255)),
            SimulatedAudio::Sine { frequency_hz: 440 },
        )),
        required_capabilities: Vec::new(),
    });
    project.add_input(Input {
        id: input(2),
        name: "Silent".into(),
        kind: InputKind::Simulated(SimulatedInput::new(
            SimulatedVideo::Solid(SolidColor::new(220, 40, 20, 255)),
            SimulatedAudio::Silence,
        )),
        required_capabilities: Vec::new(),
    });
    project.set_main_mix(MainMix::new(input(1), input(2)));
    let stored = StoredProject::from_project(
        project,
        RuntimeRouting {
            desired_program_id: Some(input(1)),
            realized_program_id: Some(input(1)),
            desired_preview_id: Some(input(2)),
            realized_preview_id: Some(input(2)),
        },
        ProjectPosition::default(),
        Vec::new(),
    )
    .unwrap();
    ProjectStore::new(path).unwrap().save(&stored).unwrap();
}

struct Daemon {
    child: Child,
    address: SocketAddr,
}

impl Daemon {
    fn start(project: &Path, env: &[(&str, &str)]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_freemixd"))
            .arg("serve")
            .arg(project)
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).read_line(&mut line);
            let _ = sender.send(line);
        });
        let line = receiver.recv_timeout(STARTUP_TIMEOUT).unwrap_or_default();
        let Ok(readiness) = line.parse::<ReadinessRecord>() else {
            let _ = child.kill();
            let _ = child.wait();
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            panic!("simulated daemon did not start: {line:?} {stderr}");
        };
        Self {
            child,
            address: readiness.address,
        }
    }

    fn project_id() -> ProjectId {
        ProjectId::new(NonZeroU128::new(57).unwrap())
    }

    fn connect_as(&self, role: Role) -> TcpSession {
        let client = Client::new(ClientConfig::new(
            "autosave-test",
            ClientType::Integration,
            role,
            "autosave-client",
            Self::project_id(),
        ))
        .unwrap();
        let mut session = TcpSession::new(client);
        session
            .connect(self.address, Duration::from_secs(10))
            .unwrap();
        session
    }

    fn connect_for_status(&self) -> (TcpSession, ProjectRecoveryStatusMessage) {
        let mut session = self.connect_as(Role::Admin);
        let deadline = Instant::now() + WAIT;
        loop {
            assert!(
                Instant::now() < deadline,
                "no project recovery status arrived"
            );
            if let SessionEvent::ProjectRecoveryStatus { status } = session.receive().unwrap() {
                return (session, status);
            }
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for_autosave(
    store: &ProjectStore,
    timeout: Duration,
    mut wanted: impl FnMut(u64, &StoredProject) -> bool,
) -> (u64, StoredProject) {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(recovery) = store.recover_autosave()
            && let Some((generation, snapshot)) = recovery.recovered
            && wanted(generation, &snapshot)
        {
            return (generation, snapshot);
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a matching autosave generation"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn simulated_daemon_autosaves_on_its_timer_and_reports_status() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("autosave.freemix");
    save_project(&path, "Autosave Show");
    let store = ProjectStore::new(&path).unwrap();
    let daemon = Daemon::start(&path, &[("FREEMIXD_AUTOSAVE_SECONDS", "1")]);
    let client = Client::new(ClientConfig::new(
        "autosave-test",
        ClientType::Integration,
        Role::Admin,
        "autosave-client",
        Daemon::project_id(),
    ))
    .unwrap();
    let mut session = TcpSession::new(client);
    session
        .connect(daemon.address, Duration::from_secs(10))
        .unwrap();

    // A durable command before the first tick lands in the next generation.
    let command = session
        .queue_command(
            CommandPayload::RenameInput {
                input: wire_input(1),
                name: "Renamed Tone".into(),
            },
            "autosave-rename",
            None,
            None,
        )
        .unwrap();
    session.flush().unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(Instant::now() < deadline, "rename result did not arrive");
        if let SessionEvent::CommandResult { result, .. } = session.receive().unwrap() {
            assert!(
                matches!(&result, CommandResult::Accepted { id, .. } if id == &command.id),
                "unexpected rename result {result:?}"
            );
            break;
        }
    }

    let (generation, snapshot) = wait_for_autosave(&store, WAIT, |_, snapshot| {
        snapshot.position().revision == 1
            && snapshot
                .project()
                .inputs()
                .iter()
                .any(|input| input.name == "Renamed Tone")
    });
    assert!(generation >= 1);
    let first_generation = generation;
    assert_eq!(snapshot.project().id(), Daemon::project_id());

    // A second timer tick keeps rotating generations.
    let (second, _) = wait_for_autosave(&store, WAIT, |generation, snapshot| {
        generation > first_generation && snapshot.position().revision == 1
    });
    assert!(second > generation, "{generation} -> {second}");
    assert!(store.list_autosaves().unwrap().len() >= 2);
    drop(session);

    // A connection made while generations exist reports the timer and newest
    // generation.
    let (_session, status) = daemon.connect_for_status();
    assert_eq!(status.autosave_interval_seconds, 1);
    assert!(status.autosave_generations >= 2);
    assert!(
        status
            .latest_autosave_generation
            .is_some_and(|latest| latest >= second),
        "latest generation {:?} must cover {second}",
        status.latest_autosave_generation
    );
    assert_eq!(status.startup_recovered_generation, None);
    assert_eq!(status.startup_recovered_revision, None);
    assert_eq!(status.startup_rejected_generations, 0);
}

#[test]
fn startup_recovers_an_unusable_manifest_from_the_newest_usable_autosave() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("recover.freemix");
    save_project(&path, "Recovered Show");
    let store = ProjectStore::new(&path).unwrap();
    let stored = store.load().unwrap();
    let written = store.write_autosave(&stored, 5).unwrap();
    assert_eq!(written.generation, 1);
    // A newer but damaged generation is reported and skipped.
    fs::write(
        store
            .autosave_path()
            .join("autosave-00000000000000000002.json"),
        b"{not a manifest",
    )
    .unwrap();
    fs::write(store.manifest_path(), b"{broken manifest").unwrap();

    let daemon = Daemon::start(&path, &[("FREEMIXD_AUTOSAVE_SECONDS", "0")]);
    let (_session, status) = daemon.connect_for_status();
    assert_eq!(status.autosave_interval_seconds, 0);
    assert_eq!(status.autosave_generations, 2);
    assert_eq!(status.latest_autosave_generation, Some(2));
    assert_eq!(status.startup_recovered_generation, Some(1));
    assert_eq!(status.startup_recovered_revision, Some(0));
    assert_eq!(status.startup_rejected_generations, 1);

    let restored = store.load().unwrap();
    assert_eq!(restored.project().name(), "Recovered Show");
    assert_eq!(restored.position().revision, 0);
}

#[test]
fn startup_refuses_autosave_recovery_when_a_journal_exists() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("journal.freemix");
    save_project(&path, "Journal Show");
    let store = ProjectStore::new(&path).unwrap();
    let stored = store.load().unwrap();
    store.write_autosave(&stored, 5).unwrap();
    fs::write(store.manifest_path(), b"{broken manifest").unwrap();
    fs::create_dir_all(store.journal_path()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_freemixd"))
        .arg("serve")
        .arg(&path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("FREEMIXD_READY"));
    assert_eq!(
        fs::read(store.manifest_path()).unwrap(),
        b"{broken manifest"
    );
}

fn send_project_recovery(
    session: &mut TcpSession,
    request_id: &str,
    operation: ProjectRecoveryOperation,
) {
    session
        .send_project_recovery_request(ProjectRecoveryRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.into(),
            operation,
        })
        .unwrap();
}

fn receive_project_recovery(
    session: &mut TcpSession,
    request_id: &str,
) -> Result<ProjectRecoveryResponse, fm_protocol::ErrorMessage> {
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(
            Instant::now() < deadline,
            "no project recovery answer for {request_id}"
        );
        match session.receive().unwrap() {
            SessionEvent::ProjectRecoveryResponse { response }
                if response.request_id == request_id =>
            {
                return Ok(response);
            }
            SessionEvent::ServerError(error) if error.request_id.as_deref() == Some(request_id) => {
                return Err(error);
            }
            SessionEvent::Event { .. }
            | SessionEvent::RuntimeEvent { .. }
            | SessionEvent::CommandResult { .. }
            | SessionEvent::ProjectRecoveryStatus { .. }
            | SessionEvent::AudioMeters { .. }
            | SessionEvent::StreamStatus { .. }
            | SessionEvent::RecorderStatus { .. }
            | SessionEvent::ReplayStatus { .. }
            | SessionEvent::TitlePhases { .. }
            | SessionEvent::SourceSyncStatus { .. }
            | SessionEvent::HealthStatus { .. } => {}
            other => panic!("unexpected event while awaiting recovery answer: {other:?}"),
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)] // status, autosave, save, busy, and permission refusals
fn on_demand_recovery_status_autosave_and_save_answer_and_enforce_permissions() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("on-demand.freemix");
    save_project(&path, "On Demand Show");
    let store = ProjectStore::new(&path).unwrap();
    let daemon = Daemon::start(&path, &[("FREEMIXD_AUTOSAVE_SECONDS", "0")]);
    let mut session = daemon.connect_as(Role::Admin);

    // Fresh bundle: status works even with no autosave generation.
    send_project_recovery(&mut session, "status-0", ProjectRecoveryOperation::Status);
    let response = receive_project_recovery(&mut session, "status-0").unwrap();
    assert_eq!(response.protocol, CURRENT_PROTOCOL_VERSION);
    assert_eq!(response.status.autosave_interval_seconds, 0);
    assert_eq!(response.status.autosave_generations, 0);
    assert_eq!(response.status.latest_autosave_generation, None);
    assert_eq!(response.status.startup_recovered_generation, None);
    assert_eq!(response.written_generation, None);
    assert_eq!(response.saved_revision, None);

    // An edit at revision 1 gives the autosave and save operations real state.
    let command = session
        .queue_command(
            CommandPayload::RenameInput {
                input: wire_input(1),
                name: "Renamed Tone".into(),
            },
            "on-demand-rename",
            None,
            None,
        )
        .unwrap();
    session.flush().unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(Instant::now() < deadline, "rename result did not arrive");
        if let SessionEvent::CommandResult { result, .. } = session.receive().unwrap() {
            assert!(
                matches!(&result, CommandResult::Accepted { id, revision, .. } if id == &command.id && *revision == 1),
                "unexpected rename result {result:?}"
            );
            break;
        }
    }

    send_project_recovery(
        &mut session,
        "autosave-1",
        ProjectRecoveryOperation::Autosave,
    );
    let response = receive_project_recovery(&mut session, "autosave-1").unwrap();
    let generation = response
        .written_generation
        .expect("autosave reports its generation");
    assert_eq!(response.saved_revision, None);
    assert_eq!(response.status.autosave_interval_seconds, 0);
    assert!(response.status.autosave_generations >= 1);
    assert!(
        response
            .status
            .latest_autosave_generation
            .is_some_and(|latest| latest >= generation)
    );
    let recovery = store.recover_autosave().unwrap();
    let (recovered_generation, snapshot) = recovery
        .recovered
        .expect("autosave generation is recoverable");
    assert_eq!(recovered_generation, generation);
    assert_eq!(snapshot.position().revision, 1);
    assert_eq!(snapshot.project().inputs()[0].name, "Renamed Tone");

    send_project_recovery(&mut session, "save-1", ProjectRecoveryOperation::Save);
    let response = receive_project_recovery(&mut session, "save-1").unwrap();
    assert_eq!(response.saved_revision, Some(1));
    assert_eq!(response.written_generation, None);
    let manifest = store.load().unwrap();
    assert_eq!(manifest.position().revision, 1);
    assert_eq!(manifest.project().inputs()[0].name, "Renamed Tone");

    // While a transition is in flight, an autosave now refuses with the
    // retryable project_busy code instead of saving a torn position.
    let fade = session
        .queue_command(
            CommandPayload::Fade {
                duration_frames: 100,
            },
            "on-demand-fade",
            None,
            None,
        )
        .unwrap();
    session.flush().unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(Instant::now() < deadline, "fade result did not arrive");
        if let SessionEvent::CommandResult { result, .. } = session.receive().unwrap() {
            assert!(
                matches!(&result, CommandResult::Accepted { id, revision, .. } if id == &fade.id && *revision == 2),
                "unexpected fade result {result:?}"
            );
            break;
        }
    }
    let generations_before_busy = store.list_autosaves().unwrap().len();
    send_project_recovery(
        &mut session,
        "busy-autosave",
        ProjectRecoveryOperation::Autosave,
    );
    let busy = receive_project_recovery(&mut session, "busy-autosave")
        .expect_err("work in flight refuses autosave now");
    assert_eq!(busy.error.code, "project_busy");
    assert!(busy.error.retryable);
    assert_eq!(
        store.list_autosaves().unwrap().len(),
        generations_before_busy
    );

    // A Viewer may read status (and gets the on-demand answer) but cannot
    // write an autosave generation or checkpoint the manifest.
    let generations_before = store.list_autosaves().unwrap().len();
    let mut viewer = daemon.connect_as(Role::Viewer);
    send_project_recovery(
        &mut viewer,
        "viewer-status",
        ProjectRecoveryOperation::Status,
    );
    let status = receive_project_recovery(&mut viewer, "viewer-status").unwrap();
    assert!(status.written_generation.is_none());
    assert_eq!(
        status.status.autosave_generations as usize,
        generations_before
    );
    for (request_id, operation) in [
        ("viewer-autosave", ProjectRecoveryOperation::Autosave),
        ("viewer-save", ProjectRecoveryOperation::Save),
    ] {
        send_project_recovery(&mut viewer, request_id, operation);
        let error = receive_project_recovery(&mut viewer, request_id)
            .expect_err("a Viewer must not write autosaves or checkpoints");
        assert_eq!(error.error.code, "permission_denied");
        assert!(!error.error.retryable);
    }
    assert_eq!(store.list_autosaves().unwrap().len(), generations_before);

    // The admin session still sees the updated status.
    send_project_recovery(&mut session, "status-1", ProjectRecoveryOperation::Status);
    let refreshed = receive_project_recovery(&mut session, "status-1").unwrap();
    assert_eq!(
        refreshed.status.autosave_generations as usize,
        generations_before
    );
    assert_eq!(
        refreshed.status.server.engine_id,
        response.status.server.engine_id
    );
}

fn send_project_bundle(
    session: &mut TcpSession,
    request_id: &str,
    operation: ProjectBundleOperation,
) {
    session
        .send_project_bundle_request(ProjectBundleRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.into(),
            operation,
        })
        .unwrap();
}

fn receive_project_bundle(
    session: &mut TcpSession,
    request_id: &str,
) -> Result<ProjectBundleResponse, fm_protocol::ErrorMessage> {
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(
            Instant::now() < deadline,
            "no project bundle answer for {request_id}"
        );
        match session.receive().unwrap() {
            SessionEvent::ProjectBundleResponse { response }
                if response.request_id == request_id =>
            {
                return Ok(response);
            }
            SessionEvent::ServerError(error) if error.request_id.as_deref() == Some(request_id) => {
                return Err(error);
            }
            SessionEvent::Event { .. }
            | SessionEvent::RuntimeEvent { .. }
            | SessionEvent::CommandResult { .. }
            | SessionEvent::ProjectRecoveryStatus { .. }
            | SessionEvent::AudioMeters { .. }
            | SessionEvent::StreamStatus { .. }
            | SessionEvent::RecorderStatus { .. }
            | SessionEvent::ReplayStatus { .. }
            | SessionEvent::TitlePhases { .. }
            | SessionEvent::SourceSyncStatus { .. }
            | SessionEvent::HealthStatus { .. } => {}
            other => panic!("unexpected event while awaiting bundle answer: {other:?}"),
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)] // export, template, append, relink, recent, perms, and locks
fn remote_project_bundle_operations_answer_and_refuse_live_bundles() {
    let directory = tempfile::tempdir().unwrap();
    let served = directory.path().join("served.freemix");
    let source = directory.path().join("source.freemix");
    save_project(&served, "Served Show");
    save_project(&source, "Source Show");
    let daemon = Daemon::start(&served, &[("FREEMIXD_AUTOSAVE_SECONDS", "0")]);
    let mut admin = daemon.connect_as(Role::Admin);

    let exported_path = directory.path().join("exported.freemix");
    send_project_bundle(
        &mut admin,
        "bundle-export",
        ProjectBundleOperation::Export {
            source: source.to_string_lossy().into_owned(),
            destination: exported_path.to_string_lossy().into_owned(),
        },
    );
    let response = receive_project_bundle(&mut admin, "bundle-export").unwrap();
    let ProjectBundleOutcome::Exported {
        project_id,
        name,
        assets,
        ..
    } = response.outcome
    else {
        panic!("expected exported outcome");
    };
    assert_eq!(project_id, "57");
    assert_eq!(name, "Source Show");
    assert_eq!(assets, 0);
    assert!(ProjectStore::new(&exported_path).unwrap().load().is_ok());

    let templated_path = directory.path().join("templated.freemix");
    send_project_bundle(
        &mut admin,
        "bundle-template",
        ProjectBundleOperation::Template {
            template: source.to_string_lossy().into_owned(),
            destination: templated_path.to_string_lossy().into_owned(),
            name: "Fresh From Template".into(),
        },
    );
    let response = receive_project_bundle(&mut admin, "bundle-template").unwrap();
    let ProjectBundleOutcome::Exported {
        project_id,
        name,
        assets,
        ..
    } = response.outcome
    else {
        panic!("expected exported template outcome");
    };
    assert_ne!(project_id, "57");
    assert_eq!(name, "Fresh From Template");
    assert_eq!(assets, 0);
    assert_eq!(
        ProjectStore::new(&templated_path)
            .unwrap()
            .load()
            .unwrap()
            .project()
            .name(),
        "Fresh From Template"
    );

    // Appending into an offline bundle saves the target with fresh entities.
    let append_target = directory.path().join("append-target.freemix");
    send_project_bundle(
        &mut admin,
        "bundle-copy-for-append",
        ProjectBundleOperation::Export {
            source: source.to_string_lossy().into_owned(),
            destination: append_target.to_string_lossy().into_owned(),
        },
    );
    receive_project_bundle(&mut admin, "bundle-copy-for-append").unwrap();
    send_project_bundle(
        &mut admin,
        "bundle-append",
        ProjectBundleOperation::Append {
            target: append_target.to_string_lossy().into_owned(),
            source: source.to_string_lossy().into_owned(),
        },
    );
    let response = receive_project_bundle(&mut admin, "bundle-append").unwrap();
    let ProjectBundleOutcome::Appended { inputs, scenes, .. } = response.outcome else {
        panic!("expected appended outcome");
    };
    assert_eq!((inputs, scenes), (2, 0));
    assert_eq!(
        ProjectStore::new(&append_target)
            .unwrap()
            .load()
            .unwrap()
            .project()
            .inputs()
            .len(),
        4
    );

    // A relink preview succeeds on an offline bundle and leaves it untouched.
    send_project_bundle(
        &mut admin,
        "bundle-relink-preview",
        ProjectBundleOperation::Relink {
            path: append_target.to_string_lossy().into_owned(),
            search: Vec::new(),
            apply: false,
        },
    );
    let response = receive_project_bundle(&mut admin, "bundle-relink-preview").unwrap();
    assert!(matches!(
        response.outcome,
        ProjectBundleOutcome::Relinked {
            resolved: 0,
            unresolved: 0,
            relinked: 0,
            imported_bytes: 0,
            applied: false,
        }
    ));

    // Recent-projects maintenance uses the explicit host file and sees the
    // offline export as available until it is removed.
    let recent_file = directory.path().join("recent.json");
    send_project_bundle(
        &mut admin,
        "recent-add",
        ProjectBundleOperation::RecentAdd {
            file: recent_file.to_string_lossy().into_owned(),
            project: exported_path.to_string_lossy().into_owned(),
            capacity: 10,
        },
    );
    let response = receive_project_bundle(&mut admin, "recent-add").unwrap();
    let ProjectBundleOutcome::Recent {
        capacity,
        total,
        entries,
        ..
    } = response.outcome
    else {
        panic!("expected recent outcome");
    };
    assert_eq!((capacity, total), (10, 1));
    assert_eq!(entries[0].name, "Source Show");
    assert_eq!(
        entries[0].state,
        fm_protocol::ProjectBundleRecentState::Available
    );

    send_project_bundle(
        &mut admin,
        "recent-list",
        ProjectBundleOperation::RecentList {
            file: recent_file.to_string_lossy().into_owned(),
        },
    );
    let response = receive_project_bundle(&mut admin, "recent-list").unwrap();
    assert!(matches!(
        response.outcome,
        ProjectBundleOutcome::Recent { total: 1, .. }
    ));
    send_project_bundle(
        &mut admin,
        "recent-remove",
        ProjectBundleOperation::RecentRemove {
            file: recent_file.to_string_lossy().into_owned(),
            project: exported_path.to_string_lossy().into_owned(),
        },
    );
    let response = receive_project_bundle(&mut admin, "recent-remove").unwrap();
    let ProjectBundleOutcome::Recent { total, removed, .. } = response.outcome else {
        panic!("expected recent outcome");
    };
    assert_eq!(total, 0);
    assert_eq!(removed.len(), 1);

    // A bundle currently served by the daemon is locked: operations that
    // would scan or mutate its journal refuse instead of touching it.
    for (request_id, operation, expected_code) in [
        (
            "locked-export",
            ProjectBundleOperation::Export {
                source: served.to_string_lossy().into_owned(),
                destination: directory
                    .path()
                    .join("locked-export.freemix")
                    .to_string_lossy()
                    .into_owned(),
            },
            "project_locked",
        ),
        (
            "locked-append",
            ProjectBundleOperation::Append {
                target: served.to_string_lossy().into_owned(),
                source: source.to_string_lossy().into_owned(),
            },
            "project_locked",
        ),
        (
            "locked-relink",
            ProjectBundleOperation::Relink {
                path: served.to_string_lossy().into_owned(),
                search: Vec::new(),
                apply: true,
            },
            "project_locked",
        ),
    ] {
        send_project_bundle(&mut admin, request_id, operation);
        let error = receive_project_bundle(&mut admin, request_id)
            .expect_err("a live served bundle must be refused");
        assert_eq!(error.error.code, expected_code, "{error:?}");
        assert!(!error.error.retryable);
    }

    // Viewer may preview relink or list recent projects, but every write
    // operation is refused as permission_denied before touching host files.
    let mut viewer = daemon.connect_as(Role::Viewer);
    send_project_bundle(
        &mut viewer,
        "viewer-preview",
        ProjectBundleOperation::Relink {
            path: append_target.to_string_lossy().into_owned(),
            search: Vec::new(),
            apply: false,
        },
    );
    assert!(receive_project_bundle(&mut viewer, "viewer-preview").is_ok());
    send_project_bundle(
        &mut viewer,
        "viewer-list",
        ProjectBundleOperation::RecentList {
            file: recent_file.to_string_lossy().into_owned(),
        },
    );
    assert!(receive_project_bundle(&mut viewer, "viewer-list").is_ok());
    for (request_id, operation) in [
        (
            "viewer-export",
            ProjectBundleOperation::Export {
                source: source.to_string_lossy().into_owned(),
                destination: directory
                    .path()
                    .join("viewer-export.freemix")
                    .to_string_lossy()
                    .into_owned(),
            },
        ),
        (
            "viewer-append",
            ProjectBundleOperation::Append {
                target: append_target.to_string_lossy().into_owned(),
                source: source.to_string_lossy().into_owned(),
            },
        ),
        (
            "viewer-recent-add",
            ProjectBundleOperation::RecentAdd {
                file: recent_file.to_string_lossy().into_owned(),
                project: exported_path.to_string_lossy().into_owned(),
                capacity: 10,
            },
        ),
    ] {
        send_project_bundle(&mut viewer, request_id, operation);
        let error = receive_project_bundle(&mut viewer, request_id)
            .expect_err("a Viewer must not write host bundles or recent files");
        assert_eq!(error.error.code, "permission_denied");
    }
    assert!(!directory.path().join("viewer-export.freemix").exists());
}
