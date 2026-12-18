//! RC-012 (Protocol 2.191): controlled live project reload, autosave restore,
//! and open of another bundle through a clean daemon restart, plus safety
//! refusals.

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
    Input, InputKind, MainMix, Project, ProjectSettings, RecorderSlot, SimulatedAudio,
    SimulatedInput, SimulatedVideo, SolidColor,
};
use fm_persistence::{MutationBatch, ProjectPosition, ProjectStore, RuntimeRouting, StoredProject};
use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, ClientType, CommandPayload, CommandResult, ProjectSwitchKind,
    ProjectSwitchOperation, ProjectSwitchRequest, ProjectSwitchResponse, Role, StructuredError,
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

fn project_id(value: u128) -> ProjectId {
    ProjectId::new(NonZeroU128::new(value).unwrap())
}

fn stored_project(id: u128, name: &str, recorded: bool) -> StoredProject {
    let frame_rate = FrameRate::new(25, 1).unwrap();
    let mut project = Project::new(
        project_id(id),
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
    if recorded {
        project.set_recording_desired(RecorderSlot::new(1).unwrap(), true);
    }
    StoredProject::from_project(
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
    .unwrap()
}

fn save_project(path: &Path, id: u128, name: &str, recorded: bool) -> StoredProject {
    let stored = stored_project(id, name, recorded);
    ProjectStore::new(path).unwrap().save(&stored).unwrap();
    stored
}

fn rewrite_name(path: &Path, name: &str) {
    let store = ProjectStore::new(path).unwrap();
    let stored = store.load().unwrap();
    let mut project = stored.project().clone();
    project.rename_project(name.to_owned()).unwrap();
    store.save(&stored.with_project(project).unwrap()).unwrap();
}

struct Daemon {
    child: Child,
    address: SocketAddr,
    project_id: ProjectId,
    exited: bool,
}

impl Daemon {
    fn start(project: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_freemixd"))
            .arg("serve")
            .arg(project)
            .env("FREEMIXD_AUTOSAVE_SECONDS", "0")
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
            panic!("daemon did not start: {line:?} {stderr}");
        };
        Self {
            child,
            address: readiness.address,
            project_id: readiness.project_id,
            exited: false,
        }
    }

    fn connect_as(&self, role: Role) -> TcpSession {
        let client = Client::new(ClientConfig::new(
            "project-switch-test",
            ClientType::Integration,
            role,
            "project-switch-client",
            self.project_id,
        ))
        .unwrap();
        let mut session = TcpSession::new(client);
        session
            .connect(self.address, Duration::from_secs(10))
            .unwrap();
        session
    }

    fn wait_exit(&mut self) -> Option<i32> {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                self.exited = true;
                return status.code();
            }
            assert!(
                Instant::now() < deadline,
                "daemon did not exit after switch"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if !self.exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Starts a daemon expected to refuse startup, returning its stderr.
fn start_expect_failure(project: &Path) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_freemixd"))
        .arg("serve")
        .arg(project)
        .env("FREEMIXD_AUTOSAVE_SECONDS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("daemon unexpectedly stayed running instead of failing startup");
        }
        thread::sleep(Duration::from_millis(10));
    };
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    assert!(
        !status.success(),
        "daemon startup should have failed: {stdout}"
    );
    assert!(
        stdout.is_empty(),
        "failed startup published readiness: {stdout}"
    );
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    stderr
}

fn switch(
    session: &mut TcpSession,
    request_id: &str,
    operation: ProjectSwitchOperation,
) -> Result<ProjectSwitchResponse, StructuredError> {
    session
        .send_project_switch_request(ProjectSwitchRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.into(),
            operation,
        })
        .unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(
            Instant::now() < deadline,
            "no answer to switch {request_id}"
        );
        match session.receive().unwrap() {
            SessionEvent::ProjectSwitchAccepted { response, .. } => {
                assert_eq!(response.request_id, request_id);
                return Ok(response);
            }
            SessionEvent::ServerError(error) if error.request_id.as_deref() == Some(request_id) => {
                return Err(error.error);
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
            other => panic!("unexpected event while awaiting switch answer: {other:?}"),
        }
    }
}

fn show_name(session: &TcpSession) -> String {
    session
        .client()
        .model()
        .state()
        .expect("ready project state")
        .show_name()
        .to_owned()
}

#[test]
fn live_project_open_stages_a_restart_pointer_and_switches_back_without_a_cycle() {
    let directory = tempfile::tempdir().unwrap();
    let a = directory.path().join("show-a.freemix");
    let b = directory.path().join("show-b.freemix");
    save_project(&a, 57, "Show A", false);
    save_project(&b, 42, "Show B", false);
    let a_canonical = fs::canonicalize(&a).unwrap();
    let b_canonical = fs::canonicalize(&b).unwrap();

    let mut daemon = Daemon::start(&a);
    assert_eq!(daemon.project_id, project_id(57));
    let mut session = daemon.connect_as(Role::Admin);
    let response = switch(
        &mut session,
        "open-b",
        ProjectSwitchOperation::Open {
            bundle: b.to_string_lossy().into_owned(),
        },
    )
    .unwrap();
    assert_eq!(response.kind, ProjectSwitchKind::Open);
    assert_eq!(response.target_bundle, b_canonical.to_string_lossy());
    assert_eq!(response.target_revision, 0);
    assert_eq!(response.target_identity.project_id, "42");
    assert_eq!(response.target_identity.engine_id, "project-42");
    assert_eq!(response.target_identity.log_id, "project-42-log");
    assert_eq!(response.target_identity.state_epoch, 0);
    assert_eq!(daemon.wait_exit(), Some(0));
    let marker = fs::read_to_string(a.join(".project-switch")).unwrap();
    assert_eq!(
        marker,
        format!(
            "v=1\noperation=open\ntarget={}\n",
            b_canonical.to_string_lossy()
        )
    );

    // Restarting with the old served path follows and consumes the pointer.
    let mut restarted = Daemon::start(&a);
    assert_eq!(restarted.project_id, project_id(42));
    assert!(!a.join(".project-switch").exists());
    let session = restarted.connect_as(Role::Admin);
    assert_eq!(show_name(&session), "Show B");
    drop(session);

    // Switching back writes a fresh pointer from B to A; the old A path has
    // no stale marker, so reopening it cannot form a cycle.
    let mut session = restarted.connect_as(Role::Admin);
    let response = switch(
        &mut session,
        "open-a",
        ProjectSwitchOperation::Open {
            bundle: a.to_string_lossy().into_owned(),
        },
    )
    .unwrap();
    assert_eq!(response.target_identity.project_id, "57");
    assert_eq!(response.target_bundle, a_canonical.to_string_lossy());
    assert_eq!(restarted.wait_exit(), Some(0));
    assert!(b.join(".project-switch").exists());

    let mut restarted_a = Daemon::start(&a);
    assert_eq!(restarted_a.project_id, project_id(57));
    let mut session = restarted_a.connect_as(Role::Admin);
    assert_eq!(show_name(&session), "Show A");
    assert!(b.join(".project-switch").exists());

    // B's leftover pointer leads back to the bundle now being served, so
    // opening B clears that stale trail instead of forming a cycle.
    let response = switch(
        &mut session,
        "open-b-again",
        ProjectSwitchOperation::Open {
            bundle: b.to_string_lossy().into_owned(),
        },
    )
    .unwrap();
    assert_eq!(response.target_identity.project_id, "42");
    assert_eq!(restarted_a.wait_exit(), Some(0));
    assert!(!b.join(".project-switch").exists());
    assert!(a.join(".project-switch").exists());
    let restarted_b = Daemon::start(&b);
    assert_eq!(restarted_b.project_id, project_id(42));
    assert_eq!(show_name(&restarted_b.connect_as(Role::Admin)), "Show B");
}

#[test]
fn live_project_restore_applies_the_newest_autosave_and_removes_the_journal() {
    let directory = tempfile::tempdir().unwrap();
    let a = directory.path().join("restore.freemix");
    save_project(&a, 57, "Original Show", false);
    let store = ProjectStore::new(&a).unwrap();

    let mut daemon = Daemon::start(&a);
    let mut session = daemon.connect_as(Role::Admin);
    let missing = switch(
        &mut session,
        "restore-none",
        ProjectSwitchOperation::Restore,
    )
    .unwrap_err();
    assert_eq!(missing.code, "not_found");

    let older = stored_project(57, "Older Autosave", false);
    store.write_autosave(&older, 5).unwrap();
    let newer = stored_project(57, "Newest Autosave", false);
    let written = store.write_autosave(&newer, 5).unwrap();
    assert_eq!(written.generation, 2);

    let response = switch(
        &mut session,
        "restore-newest",
        ProjectSwitchOperation::Restore,
    )
    .unwrap();
    assert_eq!(response.kind, ProjectSwitchKind::Restore);
    assert_eq!(
        response.target_bundle,
        fs::canonicalize(&a).unwrap().to_string_lossy()
    );
    assert_eq!(response.target_revision, 0);
    assert_eq!(response.target_identity.project_id, "57");
    assert_eq!(daemon.wait_exit(), Some(0));
    assert!(!a.join(".project-switch").exists());
    let manifest = store.load().unwrap();
    assert_eq!(manifest.project().name(), "Newest Autosave");
    assert!(!store.journal_path().exists());

    let restarted = Daemon::start(&a);
    assert_eq!(restarted.project_id, project_id(57));
    let session = restarted.connect_as(Role::Admin);
    assert_eq!(show_name(&session), "Newest Autosave");
}

#[test]
fn live_project_reload_reopens_the_durable_manifest_and_refuses_unapplied_state() {
    let directory = tempfile::tempdir().unwrap();
    let a = directory.path().join("reload.freemix");
    let store = ProjectStore::new(&a).unwrap();
    save_project(&a, 57, "Reload Before", false);

    let mut daemon = Daemon::start(&a);
    let mut session = daemon.connect_as(Role::Admin);
    rewrite_name(&a, "Reload After");
    let response = switch(&mut session, "reload-after", ProjectSwitchOperation::Reload).unwrap();
    assert_eq!(response.kind, ProjectSwitchKind::Reload);
    assert_eq!(
        response.target_bundle,
        fs::canonicalize(&a).unwrap().to_string_lossy()
    );
    assert_eq!(response.target_identity.project_id, "57");
    assert_eq!(daemon.wait_exit(), Some(0));
    assert!(!a.join(".project-switch").exists());

    let mut restarted = Daemon::start(&a);
    let session = restarted.connect_as(Role::Admin);
    assert_eq!(show_name(&session), "Reload After");
    drop(session);

    // An edit in the journal newer than the durable manifest makes reload
    // refuse instead of silently discarding accepted state.
    let mut session = restarted.connect_as(Role::Admin);
    let command = session
        .queue_command(
            CommandPayload::RenameInput {
                input: wire_input(1),
                name: "Renamed In Journal".into(),
            },
            "reload-journal-edit",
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
                "unexpected rename result: {result:?}"
            );
            break;
        }
    }
    let unapplied = switch(
        &mut session,
        "reload-unapplied",
        ProjectSwitchOperation::Reload,
    )
    .unwrap_err();
    assert_eq!(unapplied.code, "unapplied_state");
    assert_eq!(store.load().unwrap().position().revision, 0);

    let stale = stored_project(57, "Stale Autosave", false);
    store.write_autosave(&stale, 5).unwrap();
    let error = switch(
        &mut session,
        "restore-stale",
        ProjectSwitchOperation::Restore,
    )
    .unwrap_err();
    assert_eq!(error.code, "autosave_stale");
    assert_eq!(restarted.child.try_wait().unwrap(), None);
}

#[test]
#[allow(clippy::too_many_lines)] // permission, busy, overlap, and target safety cases
fn live_project_switch_refuses_permissions_busy_state_overlaps_and_locked_targets() {
    let directory = tempfile::tempdir().unwrap();
    let served = directory.path().join("served.freemix");
    let target = directory.path().join("target.freemix");
    let inner = served.join("inner.freemix");
    let unapplied = directory.path().join("unapplied.freemix");
    let pending = directory.path().join("pending.freemix");
    let active = directory.path().join("active.freemix");
    save_project(&served, 57, "Served", false);
    save_project(&target, 42, "Target", false);
    save_project(&inner, 60, "Inner", false);
    save_project(&unapplied, 43, "Unapplied", false);
    save_project(&pending, 44, "Pending", false);
    save_project(&active, 45, "Active", true);

    // A pending switch marker on a target refuses opening it.
    fs::write(pending.join(".project-switch"), b"v=1\noperation=reload\n").unwrap();
    ProjectStore::new(&unapplied)
        .unwrap()
        .append_batch(&MutationBatch::new(1, 0, 1, b"unapplied".to_vec()))
        .unwrap();

    let mut target_daemon = Daemon::start(&target);
    let mut daemon = Daemon::start(&served);
    let mut viewer = daemon.connect_as(Role::Viewer);
    let denied = switch(&mut viewer, "viewer-switch", ProjectSwitchOperation::Reload).unwrap_err();
    assert_eq!(denied.code, "permission_denied");
    assert!(!denied.retryable);

    let mut session = daemon.connect_as(Role::Admin);
    assert_eq!(
        switch(
            &mut session,
            "same-bundle",
            ProjectSwitchOperation::Open {
                bundle: served.to_string_lossy().into_owned(),
            },
        )
        .unwrap_err()
        .code,
        "same_bundle"
    );
    assert_eq!(
        switch(
            &mut session,
            "inner-bundle",
            ProjectSwitchOperation::Open {
                bundle: inner.to_string_lossy().into_owned(),
            },
        )
        .unwrap_err()
        .code,
        "project_locked"
    );
    assert_eq!(
        switch(
            &mut session,
            "missing-bundle",
            ProjectSwitchOperation::Open {
                bundle: directory
                    .path()
                    .join("missing.freemix")
                    .to_string_lossy()
                    .into_owned(),
            },
        )
        .unwrap_err()
        .code,
        "bundle_invalid"
    );
    assert_eq!(
        switch(
            &mut session,
            "unapplied-target",
            ProjectSwitchOperation::Open {
                bundle: unapplied.to_string_lossy().into_owned(),
            },
        )
        .unwrap_err()
        .code,
        "target_unapplied"
    );
    assert_eq!(
        switch(
            &mut session,
            "pending-target",
            ProjectSwitchOperation::Open {
                bundle: pending.to_string_lossy().into_owned(),
            },
        )
        .unwrap_err()
        .code,
        "switch_pending"
    );
    assert_eq!(
        switch(
            &mut session,
            "locked-target",
            ProjectSwitchOperation::Open {
                bundle: target.to_string_lossy().into_owned(),
            },
        )
        .unwrap_err()
        .code,
        "project_locked"
    );
    assert_eq!(target_daemon.child.try_wait().unwrap(), None);

    // In-flight project work refuses with retryable project_busy.
    let fade = session
        .queue_command(
            CommandPayload::Fade {
                duration_frames: 100,
            },
            "switch-busy-fade",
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
                matches!(&result, CommandResult::Accepted { id, .. } if id == &fade.id),
                "unexpected fade result: {result:?}"
            );
            break;
        }
    }
    let busy = switch(&mut session, "busy-switch", ProjectSwitchOperation::Reload).unwrap_err();
    assert_eq!(busy.code, "project_busy");
    assert!(busy.retryable);
    assert_eq!(daemon.child.try_wait().unwrap(), None);

    // A served project with desired recording active refuses before staging.
    let active_daemon = Daemon::start(&active);
    let mut active_session = active_daemon.connect_as(Role::Admin);
    let active_error = switch(
        &mut active_session,
        "active-switch",
        ProjectSwitchOperation::Reload,
    )
    .unwrap_err();
    assert_eq!(active_error.code, "project_active");
    assert!(!active_error.retryable);
    assert!(!active.join(".project-switch").exists());
}

#[test]
fn live_project_open_to_a_missing_destination_fails_once_and_recovers_without_a_loop() {
    let directory = tempfile::tempdir().unwrap();
    let a = directory.path().join("served-a.freemix");
    let b = directory.path().join("target-b.freemix");
    save_project(&a, 57, "Show A", false);
    save_project(&b, 42, "Show B", false);

    let mut daemon = Daemon::start(&a);
    let mut session = daemon.connect_as(Role::Admin);
    switch(
        &mut session,
        "open-b-before-missing",
        ProjectSwitchOperation::Open {
            bundle: b.to_string_lossy().into_owned(),
        },
    )
    .unwrap();
    assert_eq!(daemon.wait_exit(), Some(0));
    assert!(a.join(".project-switch").exists());

    // The published destination disappears before the next start.
    fs::remove_dir_all(&b).unwrap();
    let stderr = start_expect_failure(&a);
    assert!(
        !stderr.trim().is_empty(),
        "startup refusal should report why"
    );
    assert!(
        !a.join(".project-switch").exists(),
        "the one-shot pointer is consumed even when its destination is missing"
    );

    // Retrying the served path recovers A instead of looping on missing B.
    let mut restarted = Daemon::start(&a);
    assert_eq!(restarted.project_id, project_id(57));
    let session = restarted.connect_as(Role::Admin);
    assert_eq!(show_name(&session), "Show A");
    drop(session);
    assert_eq!(restarted.child.try_wait().unwrap(), None);
}

#[test]
fn live_project_switch_ignores_staging_leftovers_and_preserves_exclusive_staging() {
    let directory = tempfile::tempdir().unwrap();
    let a = directory.path().join("staging-a.freemix");
    let b = directory.path().join("staging-b.freemix");
    save_project(&a, 57, "Show A", false);
    save_project(&b, 42, "Show B", false);
    let b_canonical = fs::canonicalize(&b).unwrap();

    // Interruption before publication: marker bytes remain only in a staging
    // temporary and were never renamed to `.project-switch`.
    let stale_staging = a.join(".project-switch-tmp-999999");
    let staged_body = format!(
        "v=1\noperation=open\ntarget={}\n",
        b_canonical.to_string_lossy()
    );
    fs::write(&stale_staging, &staged_body).unwrap();

    let mut daemon = Daemon::start(&a);
    let mut session = daemon.connect_as(Role::Admin);
    assert_eq!(show_name(&session), "Show A");
    assert!(!a.join(".project-switch").exists());

    // Leftover staging files matching this daemon's pid, including the next
    // sequence candidate, must not be overwritten or deleted by publication.
    let pid = daemon.child.id();
    let old_style = a.join(format!(".project-switch-tmp-{pid}"));
    let next_sequence = a.join(format!(".project-switch-tmp-{pid}-0"));
    fs::write(&old_style, b"leftover-old").unwrap();
    fs::write(&next_sequence, b"leftover-sequenced").unwrap();

    let response = switch(
        &mut session,
        "open-b-despite-staging-leftovers",
        ProjectSwitchOperation::Open {
            bundle: b.to_string_lossy().into_owned(),
        },
    )
    .unwrap();
    assert_eq!(response.kind, ProjectSwitchKind::Open);
    assert_eq!(response.target_bundle, b_canonical.to_string_lossy());
    assert_eq!(daemon.wait_exit(), Some(0));
    assert_eq!(fs::read(&stale_staging).unwrap(), staged_body.as_bytes());
    assert_eq!(fs::read(&old_style).unwrap(), b"leftover-old");
    assert_eq!(fs::read(&next_sequence).unwrap(), b"leftover-sequenced");
    assert_eq!(
        fs::read_to_string(a.join(".project-switch")).unwrap(),
        staged_body
    );
}

#[test]
fn live_project_switch_applies_markers_left_by_interruption_after_publication() {
    let directory = tempfile::tempdir().unwrap();

    // A restore marker published before a crash, with newer autosave state
    // and an unapplied journal that must not shadow it.
    let restore = directory.path().join("restore-crash.freemix");
    save_project(&restore, 57, "Restore Original", false);
    let store = ProjectStore::new(&restore).unwrap();
    store
        .write_autosave(&stored_project(57, "Restore After Crash", false), 5)
        .unwrap();
    store
        .append_batch(&MutationBatch::new(1, 0, 1, b"unapplied".to_vec()))
        .unwrap();
    fs::write(restore.join(".project-switch"), b"v=1\noperation=restore\n").unwrap();
    let restored_daemon = Daemon::start(&restore);
    assert_eq!(restored_daemon.project_id, project_id(57));
    let restored_session = restored_daemon.connect_as(Role::Admin);
    assert_eq!(show_name(&restored_session), "Restore After Crash");
    assert!(!restore.join(".project-switch").exists());
    drop(restored_session);

    // A reload marker published before a crash is consumed at the next start.
    let reload = directory.path().join("reload-crash.freemix");
    save_project(&reload, 58, "Reload Before", false);
    rewrite_name(&reload, "Reload After");
    fs::write(reload.join(".project-switch"), b"v=1\noperation=reload\n").unwrap();
    let reloaded_daemon = Daemon::start(&reload);
    assert_eq!(reloaded_daemon.project_id, project_id(58));
    let reloaded_session = reloaded_daemon.connect_as(Role::Admin);
    assert_eq!(show_name(&reloaded_session), "Reload After");
    assert!(!reload.join(".project-switch").exists());
    drop(reloaded_session);
}

#[test]
fn live_project_switch_failed_startup_clears_unusable_markers_without_a_restart_loop() {
    let directory = tempfile::tempdir().unwrap();
    let traversal_target = std::env::temp_dir().join("..").join("escape.freemix");
    let long_target =
        std::env::temp_dir().join("a".repeat(fm_protocol::MAX_PROJECT_BUNDLE_PATH_BYTES + 1));
    let cases = [
        (
            "restore-without-autosave.freemix",
            b"v=1\noperation=restore\n".to_vec(),
        ),
        (
            "invalid-operation.freemix",
            b"v=1\noperation=swap\n".to_vec(),
        ),
        ("truncated.freemix", b"v=1\noperation=".to_vec()),
        (
            "relative-target.freemix",
            b"v=1\noperation=open\ntarget=relative.freemix\n".to_vec(),
        ),
        (
            "traversal-target.freemix",
            format!(
                "v=1\noperation=open\ntarget={}\n",
                traversal_target.to_string_lossy()
            )
            .into_bytes(),
        ),
        (
            "overlong-target.freemix",
            format!(
                "v=1\noperation=open\ntarget={}\n",
                long_target.to_string_lossy()
            )
            .into_bytes(),
        ),
        (
            "extra-fields.freemix",
            b"v=1\noperation=open\ntarget=/tmp/x\nextra=1\n".to_vec(),
        ),
    ];
    for (name, marker) in cases {
        let bundle = directory.path().join(name);
        save_project(&bundle, 57, "Recoverable Show", false);
        fs::write(bundle.join(".project-switch"), &marker).unwrap();

        let stderr = start_expect_failure(&bundle);
        assert!(!stderr.trim().is_empty());
        assert!(
            !bundle.join(".project-switch").exists(),
            "{name}: failed startup leaves no poison marker"
        );

        let recovered = Daemon::start(&bundle);
        assert_eq!(recovered.project_id, project_id(57));
        let session = recovered.connect_as(Role::Admin);
        assert_eq!(show_name(&session), "Recoverable Show");
        drop(session);
    }
}

#[test]
fn live_project_open_to_an_unusable_target_fails_once_and_recovers_without_a_loop() {
    let directory = tempfile::tempdir().unwrap();
    let cases = ["corrupt-manifest", "missing-manifest"];
    for label in cases {
        let a = directory.path().join(format!("{label}-a.freemix"));
        let b = directory.path().join(format!("{label}-b.freemix"));
        save_project(&a, 57, "Show A", false);
        save_project(&b, 42, "Show B", false);

        let mut daemon = Daemon::start(&a);
        let mut session = daemon.connect_as(Role::Admin);
        switch(
            &mut session,
            &format!("open-b-{label}"),
            ProjectSwitchOperation::Open {
                bundle: b.to_string_lossy().into_owned(),
            },
        )
        .unwrap();
        assert_eq!(daemon.wait_exit(), Some(0));
        assert!(a.join(".project-switch").exists());

        // The published destination exists but is no longer a valid bundle.
        let manifest = b.join("project.json");
        if label == "corrupt-manifest" {
            fs::write(&manifest, b"{not a manifest").unwrap();
        } else {
            fs::remove_file(&manifest).unwrap();
        }
        let stderr = start_expect_failure(&a);
        assert!(
            !stderr.trim().is_empty(),
            "{label}: startup refusal should report why"
        );
        assert!(
            !a.join(".project-switch").exists(),
            "{label}: the one-shot pointer is consumed before the unusable target is rejected"
        );
        if label == "corrupt-manifest" {
            assert_eq!(fs::read(&manifest).unwrap(), b"{not a manifest");
        } else {
            assert!(!manifest.exists());
        }

        // Retrying the served path recovers A instead of failing on B again.
        let mut recovered = Daemon::start(&a);
        assert_eq!(recovered.project_id, project_id(57), "{label}");
        let session = recovered.connect_as(Role::Admin);
        assert_eq!(show_name(&session), "Show A", "{label}");
        drop(session);
        assert_eq!(recovered.child.try_wait().unwrap(), None, "{label}");
    }
}

#[test]
fn live_project_restore_with_corrupt_autosave_consumes_marker_once_and_recovers() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("restore-corrupt.freemix");
    save_project(&bundle, 57, "Durable Show", false);
    let store = ProjectStore::new(&bundle).unwrap();
    let written = store
        .write_autosave(&stored_project(57, "Corrupt Autosave", false), 5)
        .unwrap();
    fs::write(&written.path, b"{not a manifest").unwrap();
    fs::write(bundle.join(".project-switch"), b"v=1\noperation=restore\n").unwrap();

    let stderr = start_expect_failure(&bundle);
    assert!(!stderr.trim().is_empty());
    assert!(
        !bundle.join(".project-switch").exists(),
        "failed restore consumes its one-shot marker"
    );
    assert_eq!(
        fs::read(&written.path).unwrap(),
        b"{not a manifest",
        "failed restore leaves the rejected autosave untouched"
    );
    let durable = store.load().unwrap();
    assert_eq!(durable.project().name(), "Durable Show");
    assert_eq!(durable.position().revision, 0);

    let mut recovered = Daemon::start(&bundle);
    assert_eq!(recovered.project_id, project_id(57));
    let session = recovered.connect_as(Role::Admin);
    assert_eq!(show_name(&session), "Durable Show");
    drop(session);
    assert_eq!(recovered.child.try_wait().unwrap(), None);
}
