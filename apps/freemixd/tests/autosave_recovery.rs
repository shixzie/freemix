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
    ClientType, CommandPayload, CommandResult, ProjectRecoveryStatusMessage, Role, WireInputId,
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

    fn connect_for_status(&self) -> (TcpSession, ProjectRecoveryStatusMessage) {
        let client = Client::new(ClientConfig::new(
            "autosave-test",
            ClientType::Integration,
            Role::Admin,
            "autosave-client",
            Self::project_id(),
        ))
        .unwrap();
        let mut session = TcpSession::new(client);
        session
            .connect(self.address, Duration::from_secs(10))
            .unwrap();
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
