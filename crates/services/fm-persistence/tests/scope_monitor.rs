//! SW-010 at schema 116: the scope monitor session round-trips exactly and
//! strictly in `project.json`.

use std::{
    fs,
    num::NonZeroU128,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use fm_model::{
    Input, InputKind, Project, ProjectSettings, SimulatedAudio, SimulatedInput, SimulatedVideo,
    SolidColor,
};
use fm_persistence::{ProjectPosition, ProjectStore, RuntimeRouting, StoredProject};
use fm_types::{
    AudioFormat, ChannelLayout, ColorMetadata, FrameRate, InputId, PixelFormat, ProjectId,
    SampleFormat, SampleRate, ScanMode, ScopeMonitorPoint, ScopeMonitorSettings, ScopeMonitorSplit,
    ScopeSplitOrientation, VideoDimensions, VideoFormat,
};

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(name: &str) -> Self {
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "fm-persistence-scope-monitor-{}-{sequence}-{name}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn id(value: u128) -> NonZeroU128 {
    NonZeroU128::new(value).unwrap()
}

fn project() -> Project {
    let frame_rate = FrameRate::new(30, 1).unwrap();
    let mut project = Project::new(
        ProjectId::new(id(1)),
        "Scopes",
        ProjectSettings {
            frame_rate,
            video: VideoFormat {
                dimensions: VideoDimensions::new(64, 36).unwrap(),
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
        id: InputId::new(id(10)),
        name: "Camera".into(),
        kind: InputKind::Simulated(SimulatedInput::new(
            SimulatedVideo::Solid(SolidColor::new(1, 2, 3, 255)),
            SimulatedAudio::Silence,
        )),
        required_capabilities: Vec::new(),
    });
    project
}

fn stored(project: Project) -> StoredProject {
    StoredProject::from_project(
        project,
        RuntimeRouting::default(),
        ProjectPosition::default(),
        Vec::new(),
    )
    .unwrap()
}

#[test]
fn scope_monitor_settings_round_trip_and_reject_malformed_tokens() {
    let directory = TestDirectory::new("round-trip");
    let store = ProjectStore::new(directory.path("show.freemix")).unwrap();
    let mut expected = project();
    let settings = ScopeMonitorSettings {
        point: ScopeMonitorPoint::Input(InputId::new(id(10))),
        scopes: [true, false, true, false],
        split: Some(ScopeMonitorSplit {
            orientation: ScopeSplitOrientation::Vertical,
            video_basis_points: 4_000,
            scope_basis_points: 6_000,
        }),
        cadence_frames: 15,
    };
    expected.set_scope_monitor(settings);
    assert_eq!(expected.validate(), Ok(()));
    store.save(&stored(expected.clone())).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(loaded.project(), &expected);
    assert_eq!(loaded.project().scope_monitor(), settings);

    let text = fs::read_to_string(directory.path("show.freemix/project.json")).unwrap();
    assert!(text.contains("\"schema_version\": 116"), "{text}");
    assert!(
        text.contains("\"scope_monitor\": \"input:10;waveform,vectorscope;vertical:4000:6000;15\""),
        "{text}"
    );

    for (from, to) in [
        (
            "\"scope_monitor\": \"input:10;waveform,vectorscope;vertical:4000:6000;15\"",
            "\"scope_monitor\": \"program;bogus;-;1\"",
        ),
        (
            "\"scope_monitor\": \"input:10;waveform,vectorscope;vertical:4000:6000;15\"",
            "\"scope_monitor\": \"program;parade,waveform;-;1\"",
        ),
        (
            "\"scope_monitor\": \"input:10;waveform,vectorscope;vertical:4000:6000;15\"",
            "\"scope_monitor\": \"program;-;horizontal:0:10000;1\"",
        ),
        (
            "\"scope_monitor\": \"input:10;waveform,vectorscope;vertical:4000:6000;15\"",
            "\"scope_monitor\": \"program;-;-;3601\"",
        ),
    ] {
        let broken = text.replacen(from, to, 1);
        fs::write(directory.path("show.freemix/project.json"), broken).unwrap();
        assert!(store.load().is_err(), "accepted {to}");
    }
}

#[test]
fn an_absent_scope_monitor_defaults_and_an_unknown_point_fails_validation() {
    let directory = TestDirectory::new("default");
    let store = ProjectStore::new(directory.path("show.freemix")).unwrap();
    let expected = project();
    store.save(&stored(expected.clone())).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(
        loaded.project().scope_monitor(),
        ScopeMonitorSettings::default()
    );
    let text = fs::read_to_string(directory.path("show.freemix/project.json")).unwrap();
    let without = text
        .lines()
        .filter(|line| !line.contains("\"scope_monitor\""))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(directory.path("show.freemix/project.json"), without).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(
        loaded.project().scope_monitor(),
        ScopeMonitorSettings::default(),
        "an absent key defaults to the Program session"
    );

    let mut invalid = expected;
    invalid.set_scope_monitor(ScopeMonitorSettings {
        point: ScopeMonitorPoint::Input(InputId::new(id(99))),
        ..ScopeMonitorSettings::default()
    });
    assert!(invalid.validate().is_err());
    invalid.set_scope_monitor(ScopeMonitorSettings {
        cadence_frames: 3_601,
        ..ScopeMonitorSettings::default()
    });
    assert!(invalid.validate().is_err());
}
