//! RC-012 acceptance: portable bundles, templates, append, media import, and
//! missing-media relink.

use std::{
    fs,
    num::NonZeroU128,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use fm_model::{
    Input, InputAudioStripState, InputGainMilliDb, InputKind, Layer, LayerGeometry, Project,
    ProjectSettings, Rgba8, Rotation, Scene, SourceRef,
};
use fm_persistence::{
    AppendedAssetDisposition, AssetAuditIssue, AssetAuditReason, AssetDisposition, BundleControl,
    BundleError, BundlePhase, BundleProgress, IdempotencyReceipt, MutationBatch, ProjectPosition,
    ProjectStore, RelinkResolution, RelinkSearch, RenamedEntity, RuntimeRouting, SkippedContent,
    StoredProject,
};
use fm_types::{
    AudioFormat, ChannelLayout, ColorMetadata, FrameRate, InputId, PixelFormat, ProjectId,
    SampleFormat, SampleRate, ScanMode, SceneId, VideoDimensions, VideoFormat,
};

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(name: &str) -> Self {
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "fm-persistence-bundles-{}-{sequence}-{name}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn store(&self, name: &str) -> ProjectStore {
        ProjectStore::new(self.0.join(name)).unwrap()
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn write_asset(store: &ProjectStore, key: &str, bytes: &[u8]) {
    write(&store.assets_root().join(key), bytes);
}

fn nonzero(value: u128) -> NonZeroU128 {
    NonZeroU128::new(value).unwrap()
}

fn input_id(value: u128) -> InputId {
    InputId::new(nonzero(value))
}

fn scene_id(value: u128) -> SceneId {
    SceneId::new(nonzero(value))
}

fn empty_project(id: u128, name: &str) -> Project {
    let frame_rate = FrameRate::new(30, 1).unwrap();
    Project::new(
        ProjectId::new(nonzero(id)),
        name,
        ProjectSettings {
            frame_rate,
            video: VideoFormat {
                dimensions: VideoDimensions::new(16, 9).unwrap(),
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
    )
}

fn media(id: u128, name: &str, uri: &str) -> Input {
    Input {
        id: input_id(id),
        name: name.into(),
        kind: InputKind::Media {
            asset_uri: uri.into(),
            playback: fm_model::MediaPlaybackSettings::default(),
        },
        required_capabilities: Vec::new(),
    }
}

fn media_project(id: u128, inputs: &[(u128, &str)]) -> Project {
    let mut project = empty_project(id, "Show");
    for (input, uri) in inputs {
        project.add_input(media(*input, &format!("Input {input}"), uri));
    }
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

fn layer(name: &str, source: SourceRef) -> Layer {
    Layer {
        id: next_layer_id(),
        name: name.into(),
        source,
        enabled: true,
        geometry: LayerGeometry::new(0, 0, 16, 9, Rotation::Deg0),
        crop: None,
        mask: None,
        key: None,
        effects: Vec::new(),
        opacity: 255,
        z_order: 0,
    }
}

fn uri_of(project: &StoredProject, input: u128) -> &str {
    match &project
        .project()
        .inputs()
        .iter()
        .find(|candidate| candidate.id == input_id(input))
        .unwrap()
        .kind
    {
        InputKind::Media { asset_uri, .. } => asset_uri,
        other => panic!("input {input} is not media: {other:?}"),
    }
}

/// Lists every path under `root`, relative and sorted, with `/` separators.
fn tree(root: &Path) -> Vec<String> {
    fn walk(root: &Path, directory: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                out.push(format!("{relative}/"));
                walk(root, &path, out);
            } else {
                out.push(relative);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn sibling_names(directory: &Path) -> Vec<String> {
    let mut names = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

// ---------------------------------------------------------------------------
// Portable bundles
// ---------------------------------------------------------------------------

#[test]
fn portable_bundle_copies_only_referenced_media_and_reopens_identically() {
    let temp = TestDirectory::new("portable");
    let source = temp.store("show.freemix");
    let project = stored(media_project(
        1,
        &[
            (1, "asset://clips/intro.mov"),
            (2, "asset://logo.png"),
            (3, "asset://logo.png"),
        ],
    ));
    source.save(&project).unwrap();
    write_asset(&source, "clips/intro.mov", b"intro");
    write_asset(&source, "logo.png", b"logo");
    write_asset(&source, "unused.wav", b"unused");
    source.write_autosave(&project, 2).unwrap();

    fs::create_dir(temp.path("export")).unwrap();
    let destination = ProjectStore::new(temp.path("export/show.freemix")).unwrap();
    let export = source.export_portable_bundle(&destination).unwrap();

    assert_eq!(export.project, project);
    assert_eq!(export.rewritten_inputs, Vec::<InputId>::new());
    let summary = export
        .assets
        .iter()
        .map(|asset| {
            (
                asset.source_uri.as_str(),
                asset.bundled_uri.as_str(),
                asset.bytes,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        summary,
        [
            ("asset://clips/intro.mov", "asset://clips/intro.mov", 5),
            ("asset://logo.png", "asset://logo.png", 4),
        ]
    );
    assert_eq!(
        tree(destination.root()),
        [
            ".asset-fingerprints",
            "assets/",
            "assets/clips/",
            "assets/clips/intro.mov",
            "assets/logo.png",
            "project.json",
        ]
    );
    assert_eq!(destination.load().unwrap(), project);
    assert_eq!(destination.audit_assets(&project), Vec::new());
    assert_eq!(sibling_names(&temp.path("export")), ["show.freemix"]);
    // The source is untouched.
    assert_eq!(source.load().unwrap(), project);
    assert!(source.assets_root().join("unused.wav").exists());
}

struct RecordedProgress {
    events: Vec<BundleProgress>,
    cancel_after_copy: Option<usize>,
    cancel_after_relink: Option<usize>,
    cancelled: bool,
}

impl BundleControl for RecordedProgress {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn progress(&mut self, progress: BundleProgress) {
        self.events.push(progress);
        if self.cancel_after_copy.is_some_and(|done| {
            progress.phase == BundlePhase::Copying && progress.assets_done == done
        }) || self.cancel_after_relink.is_some_and(|done| {
            progress.phase == BundlePhase::Relinking && progress.assets_done == done
        }) {
            self.cancelled = true;
        }
    }
}

#[test]
fn portable_bundle_reports_progress_and_cancels_cleanly() {
    let temp = TestDirectory::new("portable-progress");
    let source = temp.store("show.freemix");
    let project = stored(media_project(
        1,
        &[(1, "asset://clips/intro.mov"), (2, "asset://logo.png")],
    ));
    source.save(&project).unwrap();
    write_asset(&source, "clips/intro.mov", b"intro");
    write_asset(&source, "logo.png", b"logo");
    fs::create_dir(temp.path("export")).unwrap();

    let destination = ProjectStore::new(temp.path("export/good.freemix")).unwrap();
    let mut control = RecordedProgress {
        events: Vec::new(),
        cancel_after_copy: None,
        cancel_after_relink: None,
        cancelled: false,
    };
    let export = source
        .export_portable_bundle_controlled(&destination, &mut control)
        .unwrap();
    assert_eq!(export.assets.len(), 2);
    assert_eq!(
        control.events,
        [
            BundleProgress {
                phase: BundlePhase::Scanning,
                assets_done: 0,
                assets_total: 2,
                bytes_copied: 0,
            },
            BundleProgress {
                phase: BundlePhase::Copying,
                assets_done: 1,
                assets_total: 2,
                bytes_copied: 5,
            },
            BundleProgress {
                phase: BundlePhase::Copying,
                assets_done: 2,
                assets_total: 2,
                bytes_copied: 9,
            },
            BundleProgress {
                phase: BundlePhase::Saving,
                assets_done: 2,
                assets_total: 2,
                bytes_copied: 9,
            },
            BundleProgress {
                phase: BundlePhase::Publishing,
                assets_done: 2,
                assets_total: 2,
                bytes_copied: 9,
            },
            BundleProgress {
                phase: BundlePhase::Complete,
                assets_done: 2,
                assets_total: 2,
                bytes_copied: 9,
            },
        ]
    );

    let cancelled_destination = ProjectStore::new(temp.path("export/cancelled.freemix")).unwrap();
    let mut cancel = RecordedProgress {
        events: Vec::new(),
        cancel_after_copy: Some(1),
        cancel_after_relink: None,
        cancelled: false,
    };
    assert!(matches!(
        source.export_portable_bundle_controlled(&cancelled_destination, &mut cancel),
        Err(BundleError::Cancelled)
    ));
    assert_eq!(
        cancel
            .events
            .iter()
            .map(|event| event.phase)
            .collect::<Vec<_>>(),
        [BundlePhase::Scanning, BundlePhase::Copying]
    );
    assert!(!cancelled_destination.root().exists());
    assert_eq!(sibling_names(&temp.path("export")), ["good.freemix"]);
}

/// A folder slideshow (IN-009) shows every picture file directly inside its
/// asset folder, so a self-contained copy carries those pictures under the
/// same folder; other files in the folder stay behind.
#[test]
fn portable_bundle_copies_a_folder_slideshows_pictures() {
    use fm_types::still::{SlideshowConfig, SlideshowSource};

    let temp = TestDirectory::new("portable-folder-slideshow");
    let source = temp.store("show.freemix");
    let mut project = empty_project(1, "Show");
    project.add_input(Input {
        id: input_id(1),
        name: "Slides".into(),
        kind: InputKind::Slideshow(SlideshowConfig::new(SlideshowSource::Folder {
            asset_uri: "asset://slides".into(),
        })),
        required_capabilities: Vec::new(),
    });
    let project = stored(project);
    source.save(&project).unwrap();
    write_asset(&source, "slides/1.png", b"one");
    write_asset(&source, "slides/2.jpg", b"two");
    write_asset(&source, "slides/notes.txt", b"notes");
    write_asset(&source, "slides/nested/3.png", b"nested");
    write_asset(&source, "unused.png", b"unused");

    fs::create_dir(temp.path("export")).unwrap();
    let destination = ProjectStore::new(temp.path("export/show.freemix")).unwrap();
    let export = source.export_portable_bundle(&destination).unwrap();

    assert_eq!(export.project, project);
    assert_eq!(
        tree(destination.root()),
        [
            ".asset-fingerprints",
            "assets/",
            "assets/slides/",
            "assets/slides/1.png",
            "assets/slides/2.jpg",
            "project.json",
        ]
    );
    assert_eq!(
        fs::read(destination.assets_root().join("slides/2.jpg")).unwrap(),
        b"two"
    );
}

/// Whether `directory` can hold the source fixture of
/// [`portable_bundle_rewrites_keys_that_clash_or_are_illegal_elsewhere`]:
/// two keys that differ only by case, and a key ending in a dot or a space.
/// A case-insensitive filesystem (APFS, NTFS) folds `Media/` and `media` into
/// one entry before the exporter under test ever runs, and Windows strips a
/// trailing dot or space from a name it creates.
fn holds_clashing_and_illegal_keys(directory: &Path) -> bool {
    let upper = directory.join("probe-A");
    let lower = directory.join("probe-a");
    fs::write(&upper, b"upper").unwrap();
    let case_sensitive = !lower.exists();
    let _ = fs::remove_file(&upper);
    let trailing = directory.join("probe. ");
    let keeps_trailing = fs::write(&trailing, b"trailing").is_ok()
        && fs::read_dir(directory)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.file_name() == "probe. ");
    let _ = fs::remove_file(&trailing);
    let _ = fs::remove_file(directory.join("probe."));
    case_sensitive && keeps_trailing
}

#[test]
fn portable_bundle_rewrites_keys_that_clash_or_are_illegal_elsewhere() {
    let temp = TestDirectory::new("portable-keys");
    if !holds_clashing_and_illegal_keys(&temp.0) {
        eprintln!("skipping: this filesystem cannot hold the clashing source fixture");
        return;
    }
    let source = temp.store("show.freemix");
    let project = stored(media_project(
        1,
        &[
            (1, "asset://Logo.png"),
            (2, "asset://logo.png"),
            (3, "asset://aux.mov"),
            (4, "asset://dots./clip "),
            (5, "asset://Media/a.mov"),
            (6, "asset://media"),
        ],
    ));
    source.save(&project).unwrap();
    write_asset(&source, "Logo.png", b"upper");
    write_asset(&source, "logo.png", b"lower");
    write_asset(&source, "aux.mov", b"aux");
    write_asset(&source, "dots./clip ", b"dots");
    write_asset(&source, "Media/a.mov", b"a");
    write_asset(&source, "media", b"file");

    let destination = temp.store("portable.freemix");
    let export = source.export_portable_bundle(&destination).unwrap();

    let reopened = destination.load().unwrap();
    assert_eq!(reopened, export.project);
    assert_eq!(uri_of(&reopened, 1), "asset://Logo.png");
    assert_eq!(uri_of(&reopened, 2), "asset://logo-2.png");
    assert_eq!(uri_of(&reopened, 3), "asset://_aux.mov");
    assert_eq!(uri_of(&reopened, 4), "asset://dots_/clip_");
    assert_eq!(uri_of(&reopened, 5), "asset://Media/a.mov");
    // `media` as a file would clash with the `Media/` directory when folded.
    assert_eq!(uri_of(&reopened, 6), "asset://media-2");
    assert_eq!(
        export.rewritten_inputs,
        [input_id(2), input_id(3), input_id(4), input_id(6)]
    );
    for (input, bytes) in [
        (1, &b"upper"[..]),
        (2, b"lower"),
        (3, b"aux"),
        (4, b"dots"),
        (5, b"a"),
        (6, b"file"),
    ] {
        let path = destination
            .resolve_asset_uri(uri_of(&reopened, input))
            .unwrap();
        assert_eq!(fs::read(path).unwrap(), bytes, "input {input}");
    }
    // Every bundled key is distinct ignoring case.
    let mut folded = export
        .assets
        .iter()
        .map(|asset| asset.bundled_uri.to_lowercase())
        .collect::<Vec<_>>();
    folded.sort();
    folded.dedup();
    assert_eq!(folded.len(), export.assets.len());
}

#[test]
fn portable_bundle_never_overwrites_and_requires_resolvable_media() {
    let temp = TestDirectory::new("portable-refusals");
    let source = temp.store("show.freemix");
    source
        .save(&stored(media_project(1, &[(1, "asset://a.mov")])))
        .unwrap();
    write_asset(&source, "a.mov", b"a");

    // An existing destination, even an empty directory, is never replaced.
    let occupied = temp.store("occupied.freemix");
    fs::create_dir(occupied.root()).unwrap();
    assert!(matches!(
        source.export_portable_bundle(&occupied),
        Err(BundleError::DestinationExists(path)) if path == occupied.root()
    ));
    assert_eq!(tree(occupied.root()), Vec::<String>::new());

    // A destination inside the source bundle is refused.
    let nested = ProjectStore::new(source.root().join("assets/copy.freemix")).unwrap();
    assert!(matches!(
        source.export_portable_bundle(&nested),
        Err(BundleError::DestinationInsideSource(_))
    ));
    assert!(!nested.root().exists());

    // Missing media, `..` traversal, and an escaping symlink are all refused.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut inputs = vec![
        (1, "asset://a.mov"),
        (2, "asset://missing.mov"),
        (3, "asset://../show.freemix/project.json"),
    ];
    #[cfg(unix)]
    {
        write(&temp.path("outside.mov"), b"outside");
        std::os::unix::fs::symlink(
            temp.path("outside.mov"),
            source.assets_root().join("esc.mov"),
        )
        .unwrap();
        inputs.push((4, "asset://esc.mov"));
    }
    source.save(&stored(media_project(1, &inputs))).unwrap();
    let destination = temp.store("out.freemix");
    let Err(BundleError::UnresolvedAssets(issues)) = source.export_portable_bundle(&destination)
    else {
        panic!("unresolved media must be refused");
    };
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut expected = vec![
        AssetAuditIssue {
            input_id: input_id(2),
            reason: AssetAuditReason::MissingAsset,
        },
        AssetAuditIssue {
            input_id: input_id(3),
            reason: AssetAuditReason::InvalidUri,
        },
    ];
    #[cfg(unix)]
    expected.push(AssetAuditIssue {
        input_id: input_id(4),
        reason: AssetAuditReason::OutsideAssetsRoot,
    });
    assert_eq!(issues, expected);
    assert!(!destination.root().exists());
    assert!(
        sibling_names(&temp.0)
            .iter()
            .all(|name| !name.contains("staging")),
        "no staging directory may survive a refusal"
    );
}

#[cfg(unix)]
#[test]
fn portable_bundle_materializes_in_bundle_symlinks_as_regular_files() {
    let temp = TestDirectory::new("portable-symlink");
    let source = temp.store("show.freemix");
    source
        .save(&stored(media_project(
            1,
            &[(1, "asset://real.mov"), (2, "asset://alias.mov")],
        )))
        .unwrap();
    write_asset(&source, "real.mov", b"real");
    std::os::unix::fs::symlink("real.mov", source.assets_root().join("alias.mov")).unwrap();

    let destination = temp.store("copy.freemix");
    source.export_portable_bundle(&destination).unwrap();
    let alias = destination.assets_root().join("alias.mov");
    assert!(fs::symlink_metadata(&alias).unwrap().file_type().is_file());
    assert_eq!(fs::read(alias).unwrap(), b"real");
}

#[test]
fn bundle_copies_refuse_a_source_with_unapplied_journal_batches() {
    let temp = TestDirectory::new("portable-journal");
    let source = temp.store("show.freemix");
    source.save(&stored(media_project(1, &[]))).unwrap();
    source
        .append_batch(&MutationBatch::new(1, 0, 1, vec![1, 2, 3]))
        .unwrap();

    let destination = temp.store("copy.freemix");
    assert!(matches!(
        source.export_portable_bundle(&destination),
        Err(BundleError::UnappliedJournal { batches: 1 })
    ));
    assert!(matches!(
        source.instantiate_template(&destination, ProjectId::new(nonzero(9)), "New"),
        Err(BundleError::UnappliedJournal { batches: 1 })
    ));
    let target = temp.store("target.freemix");
    let target_project = stored(media_project(2, &[]));
    assert!(matches!(
        target.append_project(&target_project, &source),
        Err(BundleError::UnappliedJournal { batches: 1 })
    ));
    assert!(!destination.root().exists());
}

// ---------------------------------------------------------------------------
// Templates
// ---------------------------------------------------------------------------

#[test]
fn template_instantiation_assigns_fresh_identity_and_drops_history() {
    let temp = TestDirectory::new("template");
    let template = temp.store("lower-thirds.freemix");
    let template_project = StoredProject::from_project(
        media_project(1, &[(1, "asset://bg.png")]),
        RuntimeRouting {
            desired_program_id: Some(input_id(1)),
            realized_program_id: Some(input_id(1)),
            ..RuntimeRouting::default()
        },
        ProjectPosition {
            revision: 5,
            state_epoch: 2,
            event_sequence: 9,
            frames_rendered: 300,
            runtime_generation: 3,
            clock_time_nanos: 10_000,
        },
        vec![IdempotencyReceipt::accepted("key", "command", 4, 120)],
    )
    .unwrap();
    template.save(&template_project).unwrap();
    write_asset(&template, "bg.png", b"background");

    let destination = temp.store("tonight.freemix");
    let fresh = ProjectId::new(nonzero(77));
    for (id, name, expected) in [
        (ProjectId::new(nonzero(1)), "Tonight", "identity"),
        (fresh, "   ", "name"),
    ] {
        let result = template.instantiate_template(&destination, id, name);
        match (expected, result) {
            ("identity", Err(BundleError::TemplateIdentityReused))
            | ("name", Err(BundleError::EmptyName)) => {}
            (_, other) => panic!("unexpected {other:?}"),
        }
        assert!(!destination.root().exists());
    }

    let created = template
        .instantiate_template(&destination, fresh, "Tonight")
        .unwrap();
    let reopened = destination.load().unwrap();
    assert_eq!(reopened, created.project);
    assert_eq!(reopened.project().id(), fresh);
    assert_eq!(reopened.show_name(), "Tonight");
    assert_eq!(reopened.position(), ProjectPosition::default());
    assert_eq!(
        reopened.idempotency_receipts(),
        &[] as &[IdempotencyReceipt]
    );
    assert_eq!(
        reopened.project().inputs(),
        template_project.project().inputs()
    );
    assert_eq!(
        reopened.runtime_routing(),
        template_project.runtime_routing()
    );
    assert_eq!(
        fs::read(destination.resolve_asset_uri("asset://bg.png").unwrap()).unwrap(),
        b"background"
    );
    // The template itself is unchanged and can be instantiated again.
    assert_eq!(template.load().unwrap(), template_project);
    assert!(matches!(
        template.instantiate_template(&destination, ProjectId::new(nonzero(78)), "Again"),
        Err(BundleError::DestinationExists(_))
    ));
}

// ---------------------------------------------------------------------------
// Append
// ---------------------------------------------------------------------------

#[test]
#[allow(clippy::too_many_lines)] // one end-to-end append scenario
fn append_remaps_ids_resolves_name_clashes_and_carries_media() {
    let temp = TestDirectory::new("append");
    let target_store = temp.store("target.freemix");
    let mut target = media_project(1, &[(1, "asset://logo.png")]);
    target.rename_input(input_id(1), "Cam".into()).unwrap();
    target
        .add_scene_input_checked(scene_id(1), "Main".into(), input_id(2), "Main".into())
        .unwrap();
    let target = stored(target);
    target_store.save(&target).unwrap();
    write_asset(&target_store, "logo.png", b"target logo");
    write_asset(&target_store, "same.png", b"shared");
    write_asset(&target_store, "gone.mov", b"unrelated target file");

    let source_store = temp.store("source.freemix");
    let mut source = empty_project(2, "Source");
    source.add_input(media(10, "Cam", "asset://logo.png"));
    source.add_input(media(11, "Clip", "asset://clips/clip.mov"));
    source.add_input(media(12, "Shared", "asset://same.png"));
    source.add_input(media(13, "Gone", "asset://gone.mov"));
    source.add_scene(Scene {
        id: scene_id(7),
        name: "Lower".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![layer("clip", SourceRef::Input(input_id(11)))],
        animation: fm_model::SceneAnimation::default(),
    });
    source.add_scene(Scene {
        id: scene_id(5),
        name: "MAIN".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![
            layer("cam", SourceRef::Input(input_id(10))),
            layer("lower", SourceRef::Scene(scene_id(7))),
        ],
        animation: fm_model::SceneAnimation::default(),
    });
    source.add_input(Input {
        id: input_id(14),
        name: "Main".into(),
        kind: InputKind::Scene {
            scene_id: scene_id(5),
            audio_source: Some(input_id(11)),
        },
        required_capabilities: Vec::new(),
    });
    let strip = InputAudioStripState {
        gain: InputGainMilliDb::new(-6_000).unwrap(),
        muted: true,
        ..InputAudioStripState::default()
    };
    assert!(source.set_input_audio_strip(input_id(11), strip));
    source_store.save(&stored(source)).unwrap();
    write_asset(&source_store, "logo.png", b"source logo");
    write_asset(&source_store, "clips/clip.mov", b"clip");
    write_asset(&source_store, "same.png", b"shared");

    let (appended, report) = target_store
        .append_project(&target_store.load().unwrap(), &source_store)
        .unwrap();

    assert_eq!(
        report.inputs,
        [
            (input_id(10), input_id(3)),
            (input_id(11), input_id(4)),
            (input_id(12), input_id(5)),
            (input_id(13), input_id(6)),
            (input_id(14), input_id(7)),
        ]
    );
    assert_eq!(
        report.scenes,
        [(scene_id(7), scene_id(2)), (scene_id(5), scene_id(3))]
    );
    assert_eq!(
        report.renamed_inputs,
        [
            RenamedEntity {
                source_id: input_id(10),
                from: "Cam".into(),
                to: "Cam (2)".into(),
            },
            RenamedEntity {
                source_id: input_id(14),
                from: "Main".into(),
                to: "Main (2)".into(),
            },
        ]
    );
    assert_eq!(
        report.renamed_scenes,
        [RenamedEntity {
            source_id: scene_id(5),
            from: "MAIN".into(),
            to: "MAIN (2)".into(),
        }]
    );
    let assets = report
        .assets
        .iter()
        .map(|asset| {
            (
                asset.source_uri.as_str(),
                asset.target_uri.as_str(),
                asset.disposition,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        assets,
        [
            (
                "asset://clips/clip.mov",
                "asset://clips/clip.mov",
                AppendedAssetDisposition::Placed(AssetDisposition::Copied { bytes: 4 }),
            ),
            (
                "asset://gone.mov",
                "asset://gone-2.mov",
                AppendedAssetDisposition::MissingInSource,
            ),
            (
                "asset://logo.png",
                "asset://logo-2.png",
                AppendedAssetDisposition::Placed(AssetDisposition::Copied { bytes: 11 }),
            ),
            (
                "asset://same.png",
                "asset://same.png",
                AppendedAssetDisposition::Placed(AssetDisposition::Reused),
            ),
        ]
    );
    assert_eq!(report.skipped, SkippedContent::default());

    // The merged project validates, saves, and keeps the remapped graph.
    target_store.save(&appended).unwrap();
    let reopened = target_store.load().unwrap();
    assert_eq!(reopened, appended);
    let project = reopened.project();
    assert_eq!(project.inputs().len(), 7);
    assert_eq!(project.inputs()[0..2], target.project().inputs()[..]);
    assert_eq!(uri_of(&reopened, 3), "asset://logo-2.png");
    assert_eq!(uri_of(&reopened, 6), "asset://gone-2.mov");
    assert_eq!(project.input_audio_strip(input_id(4)), Some(strip));
    assert_eq!(
        project.inputs()[6].kind,
        InputKind::Scene {
            scene_id: scene_id(3),
            audio_source: Some(input_id(4)),
        }
    );
    let main_two = project
        .scenes()
        .iter()
        .find(|scene| scene.id == scene_id(3))
        .unwrap();
    assert_eq!(
        main_two
            .layers
            .iter()
            .map(|layer| layer.source)
            .collect::<Vec<_>>(),
        [SourceRef::Input(input_id(3)), SourceRef::Scene(scene_id(2))]
    );
    assert_eq!(
        fs::read(target_store.resolve_asset_uri("asset://logo.png").unwrap()).unwrap(),
        b"target logo"
    );
    assert_eq!(
        fs::read(
            target_store
                .resolve_asset_uri("asset://logo-2.png")
                .unwrap()
        )
        .unwrap(),
        b"source logo"
    );
    // The missing source asset never binds to the unrelated target file.
    assert_eq!(
        target_store.audit_assets(&reopened),
        [AssetAuditIssue {
            input_id: input_id(6),
            reason: AssetAuditReason::MissingAsset,
        }]
    );
    assert_eq!(reopened.position(), target.position());
}

/// An appended folder slideshow (IN-009) shows its own pictures: the
/// folder is copied under a fresh folder key, never bound to the target's
/// unrelated folder of the same name.
#[test]
fn append_copies_a_folder_slideshows_pictures_into_a_fresh_folder() {
    use fm_types::still::{SlideshowConfig, SlideshowSource};

    let slideshow = |id: u128, folder: &str| Input {
        id: input_id(id),
        name: format!("Slides {id}"),
        kind: InputKind::Slideshow(SlideshowConfig::new(SlideshowSource::Folder {
            asset_uri: folder.into(),
        })),
        required_capabilities: Vec::new(),
    };
    let folder_of = |project: &StoredProject, input: u128| match &project
        .project()
        .inputs()
        .iter()
        .find(|candidate| candidate.id == input_id(input))
        .unwrap()
        .kind
    {
        InputKind::Slideshow(config) => match &config.source {
            SlideshowSource::Folder { asset_uri } => asset_uri.clone(),
            SlideshowSource::List(_) => panic!("not a folder"),
        },
        other => panic!("not a slideshow: {other:?}"),
    };

    let temp = TestDirectory::new("append-folder-slideshow");
    let target_store = temp.store("target.freemix");
    let mut target = empty_project(1, "Target");
    target.add_input(slideshow(1, "asset://slides"));
    target_store.save(&stored(target)).unwrap();
    write_asset(&target_store, "slides/target.png", b"target picture");

    let source_store = temp.store("source.freemix");
    let mut source = empty_project(2, "Source");
    source.add_input(slideshow(10, "asset://slides"));
    source_store.save(&stored(source)).unwrap();
    write_asset(&source_store, "slides/a.png", b"source a");
    write_asset(&source_store, "slides/b.jpg", b"source b");
    write_asset(&source_store, "slides/readme.txt", b"not a picture");

    let (appended, _report) = target_store
        .append_project(&target_store.load().unwrap(), &source_store)
        .unwrap();
    // The target's own slideshow is untouched.
    assert_eq!(folder_of(&appended, 1), "asset://slides");
    let folder = folder_of(&appended, 2);
    assert_ne!(folder, "asset://slides");
    let key = folder.strip_prefix("asset://").unwrap();
    let mut names = fs::read_dir(target_store.assets_root().join(key))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, ["a.png", "b.jpg"]);
    assert_eq!(
        fs::read(target_store.assets_root().join(key).join("b.jpg")).unwrap(),
        b"source b"
    );
}

#[test]
fn append_never_binds_a_missing_source_asset_to_another_appended_asset() {
    let temp = TestDirectory::new("append-claimed-keys");
    let target_store = temp.store("target.freemix");
    let target = stored(media_project(1, &[(1, "asset://clip")]));
    target_store.save(&target).unwrap();
    write_asset(&target_store, "clip", b"target clip");

    // `clip` sorts before `clip-2`, so the missing `clip` picks its key
    // before the present source asset `clip-2` is placed. Neither may end up
    // sharing a key with another appended asset.
    let source_store = temp.store("source.freemix");
    let mut source = empty_project(2, "Source");
    source.add_input(media(10, "Missing", "asset://clip"));
    source.add_input(media(11, "Present", "asset://clip-2"));
    source.add_input(media(12, "Missing too", "asset://clip-3"));
    source_store.save(&stored(source)).unwrap();
    write_asset(&source_store, "clip-2", b"present source clip");

    let (appended, report) = target_store
        .append_project(&target_store.load().unwrap(), &source_store)
        .unwrap();
    let targets = report
        .assets
        .iter()
        .map(|asset| asset.target_uri.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(targets.len(), 3, "{:?}", report.assets);
    // Only the two missing source assets stay unresolved.
    let issues = target_store.audit_assets(&appended);
    assert_eq!(
        issues
            .iter()
            .map(|issue| (issue.input_id, issue.reason))
            .collect::<Vec<_>>(),
        [
            (input_id(2), AssetAuditReason::MissingAsset),
            (input_id(4), AssetAuditReason::MissingAsset),
        ]
    );
    assert_eq!(
        fs::read(
            target_store
                .resolve_asset_uri(uri_of(&appended, 3))
                .unwrap()
        )
        .unwrap(),
        b"present source clip"
    );
}

#[test]
fn appending_a_project_into_itself_duplicates_with_fresh_ids() {
    let temp = TestDirectory::new("append-self");
    let store = temp.store("show.freemix");
    let project = stored(media_project(1, &[(1, "asset://a.mov")]));
    store.save(&project).unwrap();
    write_asset(&store, "a.mov", b"a");

    let (appended, report) = store.append_project(&project, &store).unwrap();
    assert_eq!(report.inputs, [(input_id(1), input_id(2))]);
    assert_eq!(appended.project().inputs()[1].name, "Input 1 (2)");
    assert_eq!(uri_of(&appended, 2), "asset://a.mov");
    assert_eq!(
        report.assets[0].disposition,
        AppendedAssetDisposition::Placed(AssetDisposition::Reused)
    );
    assert_eq!(tree(&store.assets_root()), ["a.mov"]);
}

#[test]
fn append_remaps_alias_targets_and_keeps_mix_feeds() {
    let temp = TestDirectory::new("append-alias");
    let store = temp.store("show.freemix");
    let mut project = media_project(1, &[(1, "asset://a.mov")]);
    project.add_input(Input {
        id: input_id(2),
        name: "Alias".into(),
        kind: InputKind::Alias {
            target: input_id(1),
            crop: Some(fm_model::CropRect::new(1, 2, 3, 4)),
            effects: vec![fm_model::LayerEffect::new("saturation", vec![-50])],
            opacity: u8::MAX,
            mask: None,
        },
        required_capabilities: Vec::new(),
    });
    project.add_input(Input {
        id: input_id(3),
        name: "Program feed".into(),
        kind: InputKind::MixFeed(fm_model::MixFeed::Program),
        required_capabilities: Vec::new(),
    });
    let project = stored(project);
    store.save(&project).unwrap();
    write_asset(&store, "a.mov", b"a");

    let (appended, report) = store.append_project(&project, &store).unwrap();
    assert_eq!(
        report.inputs,
        [
            (input_id(1), input_id(4)),
            (input_id(2), input_id(5)),
            (input_id(3), input_id(6)),
        ]
    );
    let inputs = appended.project().inputs();
    assert_eq!(
        inputs[4].kind,
        InputKind::Alias {
            target: input_id(4),
            crop: Some(fm_model::CropRect::new(1, 2, 3, 4)),
            effects: vec![fm_model::LayerEffect::new("saturation", vec![-50])],
            opacity: u8::MAX,
            mask: None,
        }
    );
    assert_eq!(
        inputs[5].kind,
        InputKind::MixFeed(fm_model::MixFeed::Program)
    );
    assert!(appended.project().validate().is_ok());
}

fn cube(scale: f32) -> String {
    let mut text = String::from("LUT_3D_SIZE 2\n");
    for blue in 0..2_u8 {
        for green in 0..2_u8 {
            for red in 0..2_u8 {
                let [red, green, blue] = [red, green, blue].map(|value| f32::from(value) * scale);
                text += &[red, green, blue].map(|value| value.to_string()).join(" ");
                text.push('\n');
            }
        }
    }
    text
}

fn graded_with_lut(lut: u32, exposure_millistops: i16) -> fm_grade::Grade {
    fm_grade::Grade {
        exposure_millistops,
        lut: Some(fm_grade::GradeLut::new(
            fm_model::lut_asset_uri(lut_id(lut)),
            500,
        )),
        ..fm_grade::Grade::IDENTITY
    }
}

fn lut_id(value: u32) -> fm_model::LutId {
    fm_model::LutId::new(std::num::NonZeroU32::new(value).unwrap())
}

fn grade_id(value: u32) -> fm_model::GradeId {
    fm_model::GradeId::new(std::num::NonZeroU32::new(value).unwrap())
}

fn film_lut(id: u32) -> fm_model::ProjectLut {
    fm_model::ProjectLut {
        id: lut_id(id),
        name: "Film".into(),
        kind: fm_grade::CubeKind::ThreeD,
        size: 2,
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn append_keeps_input_grades_and_imports_their_library_grades_and_luts() {
    use fm_model::{GradeSource, ProjectGrade, ProjectGrading};

    let temp = TestDirectory::new("append-grades");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");

    // Target: LUT 1 "Film" and library grade 1 "Warm" already exist.
    let mut target = media_project(1, &[(1, "asset://a.mov")]);
    let mut grading = ProjectGrading::default();
    grading.add_lut(film_lut(1)).unwrap();
    grading
        .insert_grade(
            None,
            ProjectGrade {
                id: grade_id(1),
                name: "Warm".into(),
                grade: graded_with_lut(1, 100),
            },
        )
        .unwrap();
    grading
        .set_input(input_id(1), Some(GradeSource::Library(grade_id(1))))
        .unwrap();
    target.set_grading(grading);
    let target = stored(target);
    target_store.save(&target).unwrap();
    write_asset(&target_store, "a.mov", b"a");
    target_store
        .write_lut_source(lut_id(1), &cube(1.0))
        .unwrap();

    // Source: the same ids and names with different contents; input 1 uses
    // library grade 1, input 2 an inline grade, both on LUT 1. The program
    // grade is carried too, while the unused library grade and LUT stay
    // behind.
    let mut source = media_project(2, &[(1, "asset://b.mov"), (2, "asset://c.mov")]);
    let mut grading = ProjectGrading::default();
    grading.add_lut(film_lut(1)).unwrap();
    grading
        .add_lut(fm_model::ProjectLut {
            name: "Unused".into(),
            ..film_lut(7)
        })
        .unwrap();
    grading
        .insert_grade(
            None,
            ProjectGrade {
                id: grade_id(1),
                name: "Warm".into(),
                grade: graded_with_lut(1, 200),
            },
        )
        .unwrap();
    grading
        .insert_grade(
            None,
            ProjectGrade {
                id: grade_id(5),
                name: "Spare".into(),
                grade: graded_with_lut(7, 0),
            },
        )
        .unwrap();
    grading
        .set_input(input_id(1), Some(GradeSource::Library(grade_id(1))))
        .unwrap();
    grading
        .set_input(
            input_id(2),
            Some(GradeSource::Inline(Box::new(graded_with_lut(1, 300)))),
        )
        .unwrap();
    grading
        .set_program(Some(GradeSource::Inline(Box::new(graded_with_lut(1, 0)))))
        .unwrap();
    source.set_grading(grading);
    let source = stored(source);
    source_store.save(&source).unwrap();
    write_asset(&source_store, "b.mov", b"b");
    write_asset(&source_store, "c.mov", b"c");
    source_store
        .write_lut_source(lut_id(1), &cube(0.5))
        .unwrap();
    source_store
        .write_lut_source(lut_id(7), &cube(0.25))
        .unwrap();

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert_eq!(
        report.inputs,
        [(input_id(1), input_id(2)), (input_id(2), input_id(3))]
    );
    assert_eq!(report.luts, [(lut_id(1), lut_id(2))]);
    assert_eq!(report.grades, [(grade_id(1), grade_id(2))]);
    assert!(!report.skipped.program_grade);

    let grading = appended.project().grading();
    assert_eq!(
        grading
            .luts
            .iter()
            .map(|lut| (lut.id, lut.name.as_str()))
            .collect::<Vec<_>>(),
        [(lut_id(1), "Film"), (lut_id(2), "Film (2)")]
    );
    assert_eq!(grading.grades.len(), 2);
    assert_eq!(grading.grades[0].grade, graded_with_lut(1, 100));
    assert_eq!(grading.grades[1].id, grade_id(2));
    assert_eq!(grading.grades[1].name, "Warm (2)");
    assert_eq!(grading.grades[1].grade, graded_with_lut(2, 200));
    assert_eq!(
        grading.inputs.get(&input_id(1)),
        Some(&GradeSource::Library(grade_id(1)))
    );
    assert_eq!(
        grading.inputs.get(&input_id(2)),
        Some(&GradeSource::Library(grade_id(2)))
    );
    assert_eq!(
        grading.inputs.get(&input_id(3)),
        Some(&GradeSource::Inline(Box::new(graded_with_lut(2, 300))))
    );
    assert_eq!(
        grading.program,
        Some(GradeSource::Inline(Box::new(graded_with_lut(2, 0))))
    );
    assert!(appended.project().validate().is_ok());

    // The source LUT's exact text now lives under its fresh id; the
    // target's own LUT is untouched.
    target_store.save(&appended).unwrap();
    let (copied, _) = target_store.load_lut_source(&grading.luts[1]).unwrap();
    assert_eq!(&*copied, cube(0.5));
    let (original, _) = target_store.load_lut_source(&grading.luts[0]).unwrap();
    assert_eq!(&*original, cube(1.0));
    assert!(!target_store.assets_root().join("luts/3.cube").exists());
}

#[allow(clippy::too_many_lines)]
#[test]
fn append_remaps_outputs_buses_streams_stingers_and_keeps_target_singletons() {
    use fm_model::{
        AudioBus, AuxBusNumber, BusSend, GradeSource, MainMix, Output, ProjectGrading,
        StartupPolicy, StingerAudioPolicy, StingerConfig, StingerMissingMediaFallback,
        StingerSlotNumber, StreamEndpoint, StreamProtocol, StreamTarget, StreamTargetId,
    };
    use fm_types::{BusId, OutputId};

    let simulated = |id: u128, name: &str| Input {
        id: input_id(id),
        name: name.into(),
        kind: InputKind::Simulated(fm_model::SimulatedInput::new(
            fm_model::SimulatedVideo::Solid(fm_model::SolidColor::new(1, 2, 3, 255)),
            fm_model::SimulatedAudio::Silence,
        )),
        required_capabilities: Vec::new(),
    };
    let bus_id = |value: u128| BusId::new(nonzero(value));
    let output_id = |value: u128| OutputId::new(nonzero(value));
    let stream_id = |value: u128| StreamTargetId::new(nonzero(value));
    let grade = |exposure_millistops: i16| fm_grade::Grade {
        exposure_millistops,
        ..fm_grade::Grade::IDENTITY
    };

    let temp = TestDirectory::new("append-graph");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");

    let mut target = empty_project(1, "Target");
    target.add_input(simulated(1, "Target A"));
    target.add_input(simulated(2, "Target B"));
    target.set_main_mix(MainMix::new(input_id(1), input_id(2)));
    let mut grading = ProjectGrading::default();
    grading
        .set_program(Some(GradeSource::Inline(Box::new(grade(100)))))
        .unwrap();
    target.set_grading(grading);
    target.add_audio_bus(AudioBus {
        id: bus_id(10),
        name: "Program bus".into(),
        sends: Vec::new(),
    });
    target.add_scene(Scene {
        id: scene_id(20),
        name: "Target Main".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![layer("cam", SourceRef::Input(input_id(1)))],
        animation: fm_model::SceneAnimation::default(),
    });
    target.add_output(Output {
        id: output_id(30),
        name: "Program".into(),
        video_source: scene_id(20),
        audio_source: bus_id(10),
        startup: StartupPolicy::Stopped,
        required_capabilities: Vec::new(),
    });
    assert!(target.set_output_aux_bus(output_id(30), Some(AuxBusNumber::new(2).unwrap())));
    assert!(target.set_output_mix_minus(output_id(30), Some(input_id(1))));
    target.set_fade_to_black_output(output_id(30), false);
    target.set_fade_to_black_output_duration(output_id(30), Some(45));
    target.set_stinger(StingerConfig::new(
        StingerSlotNumber::new(1).unwrap(),
        input_id(1),
        false,
        2,
        StingerAudioPolicy::Muted,
        StingerMissingMediaFallback::Cut,
    ));
    target
        .add_stream_target_checked(
            StreamTarget::new(
                stream_id(40),
                "Stream".into(),
                StreamProtocol::Hls,
                StreamEndpoint::parse_for(StreamProtocol::Hls, "/tmp/target-live").unwrap(),
                None,
                output_id(30),
            )
            .unwrap(),
        )
        .unwrap();
    let target = stored(target);
    target_store.save(&target).unwrap();

    let mut source = empty_project(2, "Source");
    source.add_input(simulated(10, "Source A"));
    source.add_input(simulated(11, "Source B"));
    source.set_main_mix(MainMix::new(input_id(10), input_id(11)));
    let mut grading = ProjectGrading::default();
    grading
        .set_program(Some(GradeSource::Inline(Box::new(grade(250)))))
        .unwrap();
    source.set_grading(grading);
    source.add_audio_bus(AudioBus {
        id: bus_id(50),
        name: "Program bus".into(),
        sends: vec![BusSend {
            destination: bus_id(51),
        }],
    });
    source.add_audio_bus(AudioBus {
        id: bus_id(51),
        name: "Aux bus".into(),
        sends: Vec::new(),
    });
    source.add_scene(Scene {
        id: scene_id(60),
        name: "Source Main".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![layer("cam", SourceRef::Input(input_id(10)))],
        animation: fm_model::SceneAnimation::default(),
    });
    source.add_output(Output {
        id: output_id(70),
        name: "Program".into(),
        video_source: scene_id(60),
        audio_source: bus_id(50),
        startup: StartupPolicy::ReconcileDesiredState,
        required_capabilities: vec!["output.hd".into()],
    });
    assert!(source.set_output_aux_bus(output_id(70), Some(AuxBusNumber::new(3).unwrap())));
    assert!(source.set_output_mix_minus(output_id(70), Some(input_id(11))));
    source.set_fade_to_black_output(output_id(70), false);
    source.set_fade_to_black_output_duration(output_id(70), Some(120));
    source.set_stinger(StingerConfig::new(
        StingerSlotNumber::new(1).unwrap(),
        input_id(10),
        true,
        5,
        StingerAudioPolicy::StingerOnly,
        StingerMissingMediaFallback::Fade,
    ));
    source.set_stinger(StingerConfig::new(
        StingerSlotNumber::new(2).unwrap(),
        input_id(11),
        false,
        3,
        StingerAudioPolicy::MixWithProgram,
        StingerMissingMediaFallback::KeepProgram,
    ));
    source
        .add_stream_target_checked(
            StreamTarget::new(
                stream_id(80),
                "Stream".into(),
                StreamProtocol::Hls,
                StreamEndpoint::parse_for(StreamProtocol::Hls, "/tmp/source-live").unwrap(),
                None,
                output_id(70),
            )
            .unwrap()
            .with_startup(StartupPolicy::ReconcileDesiredState)
            .set_running(true),
        )
        .unwrap();
    let source = stored(source);
    source_store.save(&source).unwrap();

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert_eq!(
        report.inputs,
        [(input_id(10), input_id(3)), (input_id(11), input_id(4))]
    );
    assert_eq!(report.scenes, [(scene_id(60), scene_id(21))]);
    assert_eq!(
        report.audio_buses,
        [(bus_id(50), bus_id(11)), (bus_id(51), bus_id(12))]
    );
    assert_eq!(report.outputs, [(output_id(70), output_id(31))]);
    assert_eq!(report.stream_targets, [(stream_id(80), stream_id(41))]);
    assert_eq!(
        report.stingers,
        [
            (
                StingerSlotNumber::new(1).unwrap(),
                StingerSlotNumber::new(2).unwrap()
            ),
            (
                StingerSlotNumber::new(2).unwrap(),
                StingerSlotNumber::new(3).unwrap()
            ),
        ]
    );
    assert_eq!(
        report.renamed_audio_buses,
        [RenamedEntity {
            source_id: bus_id(50),
            from: "Program bus".into(),
            to: "Program bus (2)".into(),
        }]
    );
    assert_eq!(
        report.renamed_outputs,
        [RenamedEntity {
            source_id: output_id(70),
            from: "Program".into(),
            to: "Program (2)".into(),
        }]
    );
    assert_eq!(
        report.renamed_stream_targets,
        [RenamedEntity {
            source_id: stream_id(80),
            from: "Stream".into(),
            to: "Stream (2)".into(),
        }]
    );
    assert_eq!(
        report.skipped,
        SkippedContent {
            main_mix: true,
            program_grade: true,
            ..SkippedContent::default()
        }
    );

    let project = appended.project();
    let buses = project.audio_buses();
    assert_eq!(buses.len(), 3);
    assert_eq!(
        (buses[1].id, buses[1].name.as_str()),
        (bus_id(11), "Program bus (2)")
    );
    assert_eq!(buses[1].sends.len(), 1);
    assert_eq!(buses[1].sends[0].destination, bus_id(12));
    let outputs = project.outputs();
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[1].id, output_id(31));
    assert_eq!(outputs[1].name, "Program (2)");
    assert_eq!(outputs[1].video_source, scene_id(21));
    assert_eq!(outputs[1].audio_source, bus_id(11));
    assert_eq!(outputs[1].startup, StartupPolicy::ReconcileDesiredState);
    assert_eq!(outputs[1].required_capabilities, ["output.hd"]);
    assert_eq!(
        project.output_aux_bus(output_id(30)),
        Some(AuxBusNumber::new(2).unwrap())
    );
    assert_eq!(
        project.output_aux_bus(output_id(31)),
        Some(AuxBusNumber::new(3).unwrap())
    );
    assert_eq!(
        project.output_mix_minus_input(output_id(30)),
        Some(input_id(1))
    );
    assert_eq!(
        project.output_mix_minus_input(output_id(31)),
        Some(input_id(4))
    );
    assert!(!project.fade_to_black_affects(output_id(30)));
    assert!(!project.fade_to_black_affects(output_id(31)));
    assert_eq!(
        project.fade_to_black_output_durations().get(&output_id(30)),
        Some(&45)
    );
    assert_eq!(
        project.fade_to_black_output_durations().get(&output_id(31)),
        Some(&120)
    );
    let streams = project.stream_targets();
    assert_eq!(streams.len(), 2);
    assert_eq!(streams[1].id(), stream_id(41));
    assert_eq!(streams[1].name(), "Stream (2)");
    assert_eq!(streams[1].output(), output_id(31));
    assert_eq!(streams[1].endpoint().as_str(), "/tmp/source-live");
    assert_eq!(streams[1].startup(), StartupPolicy::ReconcileDesiredState);
    assert!(streams[1].running());
    let stingers = project.stingers();
    assert_eq!(stingers.len(), 3);
    assert_eq!(
        (stingers[1].slot.number(), stingers[1].media_input),
        (2, input_id(3))
    );
    assert_eq!(stingers[1].cut_point_frames, 5);
    assert_eq!(stingers[1].audio_policy, StingerAudioPolicy::StingerOnly);
    assert_eq!(
        (stingers[2].slot.number(), stingers[2].media_input),
        (3, input_id(4))
    );
    assert_eq!(
        stingers[2].missing_media_fallback,
        StingerMissingMediaFallback::KeepProgram
    );
    let main_mix = project.main_mix().unwrap();
    assert_eq!(
        (main_mix.desired_program, main_mix.desired_preview),
        (input_id(1), input_id(2))
    );
    assert_eq!(
        project.grading().program,
        Some(GradeSource::Inline(Box::new(grade(100))))
    );
    assert!(project.validate().is_ok());

    target_store.save(&appended).unwrap();
    assert_eq!(target_store.load().unwrap(), appended);
}

#[test]
fn append_remaps_scripts_and_screen_capture_restore_tokens() {
    use std::collections::BTreeMap;

    use fm_model::{Input, InputKind, Project, ProjectSettings, Script};
    use fm_types::screen_capture::{ScreenCaptureConfig, ScreenCaptureTarget};
    use fm_types::{
        AudioFormat, ChannelLayout, ColorMetadata, FrameRate, PixelFormat, ProjectId, SampleFormat,
        SampleRate, ScanMode, VideoDimensions, VideoFormat,
    };

    let temp = TestDirectory::new("append-scripts");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");

    let mut target = empty_project(1, "Target");
    target.set_scripts(vec![Script {
        id: 1,
        name: "Setup".into(),
        source: "cut\n".into(),
    }]);
    let target = stored(target);
    target_store.save(&target).unwrap();

    let frame_rate = FrameRate::new(25, 1).unwrap();
    let mut source = Project::new(
        ProjectId::new(nonzero(2)),
        "Source",
        ProjectSettings {
            frame_rate,
            video: VideoFormat {
                dimensions: VideoDimensions::new(16, 9).unwrap(),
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
    source.add_input(Input {
        id: input_id(10),
        name: "Screen".into(),
        kind: InputKind::ScreenCapture(ScreenCaptureConfig::new(ScreenCaptureTarget::Screen {
            index: 0,
        })),
        required_capabilities: Vec::new(),
    });
    source.set_scripts(vec![
        Script {
            id: 1,
            name: "Setup".into(),
            source: "cut\n".into(),
        },
        Script {
            id: 5,
            name: "One".into(),
            source: "preview 1\ncut\n".into(),
        },
    ]);
    assert!(
        source.set_screen_capture_restore_tokens(BTreeMap::from([(
            input_id(10),
            "token-abc".into(),
        )]))
    );
    let source = stored(source);
    source_store.save(&source).unwrap();

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert_eq!(report.inputs, [(input_id(10), input_id(1))]);
    assert_eq!(report.scripts, [(1, 2), (5, 3)]);
    assert_eq!(
        report.renamed_scripts,
        [RenamedEntity {
            source_id: 1,
            from: "Setup".into(),
            to: "Setup (2)".into(),
        }]
    );
    let project = appended.project();
    assert_eq!(
        project
            .scripts()
            .iter()
            .map(|script| (script.id, script.name.as_str(), script.source.as_str()))
            .collect::<Vec<_>>(),
        [
            (1, "Setup", "cut\n"),
            (2, "Setup (2)", "cut\n"),
            (3, "One", "preview 1\ncut\n"),
        ]
    );
    assert_eq!(project.script_run().last_run, 0);
    assert!(project.script_run().is_empty());
    assert_eq!(
        project.screen_capture_restore_tokens().get(&input_id(1)),
        Some(&"token-abc".to_owned())
    );
    assert!(project.validate().is_ok());
    target_store.save(&appended).unwrap();
    assert_eq!(target_store.load().unwrap(), appended);
}

#[allow(clippy::too_many_lines)]
#[test]
fn append_remaps_cue_lists_and_production_clocks() {
    use fm_model::{
        AudioBus, Cue, CueAction, CueClockOperation, CueGain, CueList, CueMute, CuePending,
        CueRunState, Output, Script, StartupPolicy, StingerAudioPolicy, StingerConfig,
        StingerMissingMediaFallback, StingerSlotNumber, StreamEndpoint, StreamProtocol,
        StreamTarget, StreamTargetId, TransitionEffect,
    };
    use fm_types::{
        InputTarget, ProjectClock, ProjectClockDirection, ProjectClockKind, ProjectClockOverrun,
        ProjectDurationFormat, ProjectSessionKind,
    };

    let simulated = |id: u128, name: &str| Input {
        id: input_id(id),
        name: name.into(),
        kind: InputKind::Simulated(fm_model::SimulatedInput::new(
            fm_model::SimulatedVideo::Solid(fm_model::SolidColor::new(1, 2, 3, 255)),
            fm_model::SimulatedAudio::Silence,
        )),
        required_capabilities: Vec::new(),
    };
    let bus_id = |value: u128| fm_types::BusId::new(nonzero(value));
    let output_id = |value: u128| fm_types::OutputId::new(nonzero(value));
    let stream_id = |value: u128| StreamTargetId::new(nonzero(value));
    let slot = |value: u8| StingerSlotNumber::new(value).unwrap();

    let temp = TestDirectory::new("append-cues-clocks");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");

    let mut target = empty_project(1, "Target");
    target.add_input(simulated(1, "Target A"));
    target.add_input(simulated(2, "Target B"));
    target.restore_production_clocks(vec![ProjectClock {
        name: "Countdown".into(),
        kind: ProjectClockKind::Session {
            kind: ProjectSessionKind::Recording,
            format: ProjectDurationFormat::Compact,
        },
    }]);
    target.set_stinger(StingerConfig::new(
        slot(1),
        input_id(1),
        false,
        2,
        StingerAudioPolicy::Muted,
        StingerMissingMediaFallback::Cut,
    ));
    let target_list = CueList {
        id: 1,
        name: "Target cues".into(),
        cues: vec![Cue {
            id: 1,
            name: "Open".into(),
            actions: vec![CueAction::PlaylistStart],
            auto_follow: false,
        }],
        state: CueRunState {
            standby: Some(1),
            ..CueRunState::default()
        },
    };
    target.set_cue_lists(vec![target_list.clone()]);
    let target = stored(target);
    target_store.save(&target).unwrap();

    let mut source = empty_project(2, "Source");
    source.add_input(simulated(10, "Source A"));
    source.add_input(simulated(11, "Source B"));
    source.add_audio_bus(AudioBus {
        id: bus_id(50),
        name: "Source bus".into(),
        sends: Vec::new(),
    });
    source.add_scene(Scene {
        id: scene_id(60),
        name: "Source Main".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![layer("cam", SourceRef::Input(input_id(10)))],
        animation: fm_model::SceneAnimation::default(),
    });
    source.add_output(Output {
        id: output_id(70),
        name: "Source output".into(),
        video_source: scene_id(60),
        audio_source: bus_id(50),
        startup: StartupPolicy::Stopped,
        required_capabilities: Vec::new(),
    });
    source
        .add_stream_target_checked(
            StreamTarget::new(
                stream_id(80),
                "Cue stream".into(),
                StreamProtocol::Hls,
                StreamEndpoint::parse_for(StreamProtocol::Hls, "/tmp/source-cue-live").unwrap(),
                None,
                output_id(70),
            )
            .unwrap(),
        )
        .unwrap();
    source.set_stinger(StingerConfig::new(
        slot(3),
        input_id(10),
        false,
        2,
        StingerAudioPolicy::Muted,
        StingerMissingMediaFallback::Cut,
    ));
    source.set_scripts(vec![Script {
        id: 5,
        name: "Cue script".into(),
        source: "cut\n".into(),
    }]);
    source.restore_production_clocks(vec![
        ProjectClock {
            name: "Countdown".into(),
            kind: ProjectClockKind::Timer {
                direction: ProjectClockDirection::CountDown,
                preset_nanos: 300_000_000_000,
                limit_nanos: None,
                overrun: ProjectClockOverrun::StopAtTarget,
                format: ProjectDurationFormat::HoursMinutesSeconds,
            },
        },
        ProjectClock {
            name: "Countdown-2".into(),
            kind: ProjectClockKind::Session {
                kind: ProjectSessionKind::Stream,
                format: ProjectDurationFormat::Seconds,
            },
        },
        ProjectClock {
            name: "MediaClock".into(),
            kind: ProjectClockKind::MediaRemaining {
                input: Some(input_id(10)),
                format: ProjectDurationFormat::HoursMinutesSeconds,
            },
        },
    ]);
    source.set_cue_lists(vec![
        CueList {
            id: 1,
            name: "Source cues".into(),
            cues: vec![Cue {
                id: 1,
                name: "Roll".into(),
                actions: vec![
                    CueAction::Preview {
                        input: InputTarget::Fixed(input_id(10)),
                    },
                    CueAction::Take {
                        input: Some(InputTarget::Fixed(input_id(11))),
                        effect: TransitionEffect::Stinger(slot(3)),
                        duration_frames: 25,
                    },
                    CueAction::OverlayOn {
                        channel: 2,
                        input: InputTarget::Fixed(input_id(10)),
                    },
                    CueAction::AudioGain {
                        input: InputTarget::Preview,
                        gain: CueGain::Set(-6_000),
                    },
                    CueAction::AudioMute {
                        input: InputTarget::Fixed(input_id(11)),
                        mute: CueMute::Set(true),
                    },
                    CueAction::Stream {
                        target: stream_id(80),
                        start: true,
                    },
                    CueAction::RunScript { script: 5 },
                    CueAction::Clock {
                        name: "Countdown".into(),
                        operation: CueClockOperation::SetValue(5_000_000_000),
                    },
                    CueAction::Wait { frames: 30 },
                    CueAction::Clock {
                        name: "MediaClock".into(),
                        operation: CueClockOperation::Start,
                    },
                ],
                auto_follow: false,
            }],
            state: CueRunState {
                standby: Some(1),
                live: Some(1),
                pending: Some(CuePending {
                    cue: 1,
                    action: 9,
                    due_frame: 120,
                }),
                played: vec![1],
                fault: None,
                armed: None,
                targets: None,
            },
        },
        CueList {
            id: 9,
            name: "Spare cues".into(),
            cues: Vec::new(),
            state: CueRunState::default(),
        },
    ]);
    let source = stored(source);
    source_store.save(&source).unwrap();

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert_eq!(
        report.inputs,
        [(input_id(10), input_id(3)), (input_id(11), input_id(4))]
    );
    assert_eq!(report.stream_targets, [(stream_id(80), stream_id(1))]);
    assert_eq!(report.stingers, [(slot(3), slot(2))]);
    assert_eq!(report.scripts, [(5, 1)]);
    assert_eq!(
        report.production_clocks,
        [
            ("Countdown".to_owned(), "Countdown-3".to_owned()),
            ("Countdown-2".to_owned(), "Countdown-2".to_owned()),
            ("MediaClock".to_owned(), "MediaClock".to_owned()),
        ]
    );
    assert_eq!(
        report.renamed_production_clocks,
        [RenamedEntity {
            source_id: "Countdown".into(),
            from: "Countdown".into(),
            to: "Countdown-3".into(),
        }]
    );
    assert_eq!(report.cue_lists, [(1, 2), (9, 3)]);
    assert_eq!(report.skipped, SkippedContent::default());

    let project = appended.project();
    let clocks = project.production_clocks();
    assert_eq!(
        clocks
            .iter()
            .map(|clock| clock.name.as_str())
            .collect::<Vec<_>>(),
        ["Countdown", "Countdown-3", "Countdown-2", "MediaClock"]
    );
    assert_eq!(
        clocks[0].kind,
        ProjectClockKind::Session {
            kind: ProjectSessionKind::Recording,
            format: ProjectDurationFormat::Compact,
        }
    );
    assert_eq!(clocks[1].kind, source.project().production_clocks()[0].kind);
    assert_eq!(clocks[2].kind, source.project().production_clocks()[1].kind);
    assert_eq!(
        clocks[3].kind,
        ProjectClockKind::MediaRemaining {
            input: Some(input_id(3)),
            format: ProjectDurationFormat::HoursMinutesSeconds,
        }
    );

    let lists = project.cue_lists();
    assert_eq!(lists.len(), 3);
    assert_eq!(lists[0], target_list);
    assert_eq!((lists[1].id, lists[1].name.as_str()), (2, "Source cues"));
    assert_eq!(lists[1].state, CueRunState::default());
    assert_eq!((lists[2].id, lists[2].name.as_str()), (3, "Spare cues"));
    assert_eq!(lists[2].state, CueRunState::default());
    assert_eq!(
        lists[1].cues[0].actions,
        [
            CueAction::Preview {
                input: InputTarget::Fixed(input_id(3)),
            },
            CueAction::Take {
                input: Some(InputTarget::Fixed(input_id(4))),
                effect: TransitionEffect::Stinger(slot(2)),
                duration_frames: 25,
            },
            CueAction::OverlayOn {
                channel: 2,
                input: InputTarget::Fixed(input_id(3)),
            },
            CueAction::AudioGain {
                input: InputTarget::Preview,
                gain: CueGain::Set(-6_000),
            },
            CueAction::AudioMute {
                input: InputTarget::Fixed(input_id(4)),
                mute: CueMute::Set(true),
            },
            CueAction::Stream {
                target: stream_id(1),
                start: true,
            },
            CueAction::RunScript { script: 1 },
            CueAction::Clock {
                name: "Countdown-3".into(),
                operation: CueClockOperation::SetValue(5_000_000_000),
            },
            CueAction::Wait { frames: 30 },
            CueAction::Clock {
                name: "MediaClock".into(),
                operation: CueClockOperation::Start,
            },
        ]
    );

    assert!(project.validate().is_ok());
    target_store.save(&appended).unwrap();
    assert_eq!(target_store.load().unwrap(), appended);
}

#[allow(clippy::too_many_lines)]
#[test]
fn append_remaps_shortcuts_and_merges_ptz_presets() {
    use fm_model::{
        AudioBus, Cue, CueAction, CueClockOperation, CueList, CueRunState, Output, Script,
        Shortcut, ShortcutAction, ShortcutCueOperation, ShortcutKey, StartupPolicy,
        StingerAudioPolicy, StingerConfig, StingerMissingMediaFallback, StingerSlotNumber,
        StreamEndpoint, StreamProtocol, StreamTarget, StreamTargetId, TransitionEffect,
    };
    use fm_ptz::{
        CameraId, PresetId, PresetVirtualInput, PresetVirtualInputId, PresetVirtualInputs,
    };
    use fm_types::{
        InputTarget, ProjectClock, ProjectClockKind, ProjectDurationFormat, ProjectSessionKind,
    };

    let simulated = |id: u128, name: &str| Input {
        id: input_id(id),
        name: name.into(),
        kind: InputKind::Simulated(fm_model::SimulatedInput::new(
            fm_model::SimulatedVideo::Solid(fm_model::SolidColor::new(1, 2, 3, 255)),
            fm_model::SimulatedAudio::Silence,
        )),
        required_capabilities: Vec::new(),
    };
    let bus_id = |value: u128| fm_types::BusId::new(nonzero(value));
    let output_id = |value: u128| fm_types::OutputId::new(nonzero(value));
    let stream_id = |value: u128| StreamTargetId::new(nonzero(value));
    let slot = |value: u8| StingerSlotNumber::new(value).unwrap();
    let preset_id = |camera: &str, preset| {
        PresetVirtualInputId::new(CameraId::new(camera).unwrap(), PresetId::new(preset))
    };

    let temp = TestDirectory::new("append-shortcuts-ptz");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");

    let mut target = empty_project(1, "Target");
    target.add_input(simulated(1, "Target A"));
    target.add_input(simulated(2, "Target B"));
    target.restore_production_clocks(vec![ProjectClock {
        name: "Clock".into(),
        kind: ProjectClockKind::Session {
            kind: ProjectSessionKind::Recording,
            format: ProjectDurationFormat::Compact,
        },
    }]);
    target.set_stinger(StingerConfig::new(
        slot(1),
        input_id(1),
        false,
        2,
        StingerAudioPolicy::Muted,
        StingerMissingMediaFallback::Cut,
    ));
    let target_list = CueList {
        id: 1,
        name: "Target list".into(),
        cues: Vec::new(),
        state: CueRunState::default(),
    };
    target.set_cue_lists(vec![target_list.clone()]);
    let target_shortcut = Shortcut {
        id: 7,
        name: "Target shortcut".into(),
        enabled: true,
        key: Some(ShortcutKey::plain("F9")),
        osc: Some("shared".into()),
        action: ShortcutAction::Cue {
            list: 1,
            operation: ShortcutCueOperation::Back,
        },
    };
    target.set_shortcuts(vec![target_shortcut.clone()]);
    let mut target_presets = PresetVirtualInputs::new();
    target_presets
        .insert(
            PresetVirtualInput::new(preset_id("cam-a", 1))
                .with_name("Target A")
                .enabled(true),
        )
        .unwrap();
    target_presets
        .insert(
            PresetVirtualInput::new(preset_id("cam-c", 3))
                .with_name("Target C")
                .enabled(false),
        )
        .unwrap();
    target
        .set_ptz_presets_document(target_presets.to_document())
        .unwrap();
    let target = stored(target);
    target_store.save(&target).unwrap();

    let mut source = empty_project(2, "Source");
    source.add_input(simulated(10, "Source A"));
    source.add_input(simulated(11, "Source B"));
    source.add_audio_bus(AudioBus {
        id: bus_id(50),
        name: "Source bus".into(),
        sends: Vec::new(),
    });
    source.add_scene(Scene {
        id: scene_id(60),
        name: "Source Main".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![layer("cam", SourceRef::Input(input_id(10)))],
        animation: fm_model::SceneAnimation::default(),
    });
    source.add_output(Output {
        id: output_id(70),
        name: "Source output".into(),
        video_source: scene_id(60),
        audio_source: bus_id(50),
        startup: StartupPolicy::Stopped,
        required_capabilities: Vec::new(),
    });
    source
        .add_stream_target_checked(
            StreamTarget::new(
                stream_id(80),
                "Shortcut stream".into(),
                StreamProtocol::Hls,
                StreamEndpoint::parse_for(StreamProtocol::Hls, "/tmp/source-shortcut-live")
                    .unwrap(),
                None,
                output_id(70),
            )
            .unwrap(),
        )
        .unwrap();
    source.set_stinger(StingerConfig::new(
        slot(3),
        input_id(10),
        false,
        2,
        StingerAudioPolicy::Muted,
        StingerMissingMediaFallback::Cut,
    ));
    source.set_scripts(vec![Script {
        id: 5,
        name: "Shortcut script".into(),
        source: "cut\n".into(),
    }]);
    source.restore_production_clocks(vec![ProjectClock {
        name: "Clock".into(),
        kind: ProjectClockKind::Session {
            kind: ProjectSessionKind::Stream,
            format: ProjectDurationFormat::Seconds,
        },
    }]);
    source.set_cue_lists(vec![CueList {
        id: 1,
        name: "Source list".into(),
        cues: vec![Cue {
            id: 4,
            name: "Go".into(),
            actions: vec![CueAction::PlaylistStart],
            auto_follow: false,
        }],
        state: CueRunState::default(),
    }]);
    source.set_shortcuts(vec![
        Shortcut {
            id: 1,
            name: "Clash key".into(),
            enabled: true,
            key: Some(ShortcutKey::plain("F9")),
            osc: None,
            action: ShortcutAction::Script { script: 5 },
        },
        Shortcut {
            id: 2,
            name: "Clash osc".into(),
            enabled: true,
            key: None,
            osc: Some("shared".into()),
            action: ShortcutAction::Cue {
                list: 1,
                operation: ShortcutCueOperation::Stop,
            },
        },
        Shortcut {
            id: 3,
            name: "Mapped actions".into(),
            enabled: true,
            key: Some(ShortcutKey::plain("F10")),
            osc: Some("mapped".into()),
            action: ShortcutAction::Actions(vec![
                CueAction::OverlayOn {
                    channel: 1,
                    input: InputTarget::Fixed(input_id(10)),
                },
                CueAction::Take {
                    input: Some(InputTarget::Fixed(input_id(11))),
                    effect: TransitionEffect::Stinger(slot(3)),
                    duration_frames: 25,
                },
                CueAction::Stream {
                    target: stream_id(80),
                    start: true,
                },
                CueAction::RunScript { script: 5 },
                CueAction::Clock {
                    name: "Clock".into(),
                    operation: CueClockOperation::Start,
                },
            ]),
        },
        Shortcut {
            id: 4,
            name: "Mapped cue".into(),
            enabled: false,
            key: Some(ShortcutKey::plain("F11")),
            osc: None,
            action: ShortcutAction::Cue {
                list: 1,
                operation: ShortcutCueOperation::Go { cue: Some(4) },
            },
        },
        Shortcut {
            id: 5,
            name: "Mapped script".into(),
            enabled: true,
            key: None,
            osc: Some("run".into()),
            action: ShortcutAction::Script { script: 5 },
        },
    ]);
    let mut source_presets = PresetVirtualInputs::new();
    source_presets
        .insert(
            PresetVirtualInput::new(preset_id("cam-a", 1))
                .with_name("Source A")
                .enabled(true),
        )
        .unwrap();
    source_presets
        .insert(
            PresetVirtualInput::new(preset_id("cam-b", 2))
                .with_name("Wide")
                .with_thumbnail("asset://wide.png")
                .enabled(true),
        )
        .unwrap();
    let source_ptz_document = source_presets.to_document();
    source
        .set_ptz_presets_document(source_ptz_document.clone())
        .unwrap();
    let source = stored(source);
    source_store.save(&source).unwrap();

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert_eq!(
        report.inputs,
        [(input_id(10), input_id(3)), (input_id(11), input_id(4))]
    );
    assert_eq!(report.stream_targets, [(stream_id(80), stream_id(1))]);
    assert_eq!(report.stingers, [(slot(3), slot(2))]);
    assert_eq!(report.scripts, [(5, 1)]);
    assert_eq!(
        report.production_clocks,
        [("Clock".to_owned(), "Clock-2".to_owned())]
    );
    assert_eq!(report.cue_lists, [(1, 2)]);
    assert_eq!(report.shortcuts, [(3, 8), (4, 9), (5, 10)]);
    assert_eq!(
        report.skipped,
        SkippedContent {
            shortcuts: 2,
            ptz_presets: 1,
            ..SkippedContent::default()
        }
    );

    let project = appended.project();
    let lists = project.cue_lists();
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[0], target_list);
    assert_eq!((lists[1].id, lists[1].name.as_str()), (2, "Source list"));
    assert_eq!(lists[1].cues, source.project().cue_lists()[0].cues);
    assert_eq!(lists[1].state, CueRunState::default());
    let shortcuts = project.shortcuts();
    assert_eq!(shortcuts.len(), 4);
    assert_eq!(shortcuts[0], target_shortcut);
    assert_eq!(
        (shortcuts[1].id, shortcuts[1].name.as_str()),
        (8, "Mapped actions")
    );
    assert_eq!(
        shortcuts[1].action,
        ShortcutAction::Actions(vec![
            CueAction::OverlayOn {
                channel: 1,
                input: InputTarget::Fixed(input_id(3)),
            },
            CueAction::Take {
                input: Some(InputTarget::Fixed(input_id(4))),
                effect: TransitionEffect::Stinger(slot(2)),
                duration_frames: 25,
            },
            CueAction::Stream {
                target: stream_id(1),
                start: true,
            },
            CueAction::RunScript { script: 1 },
            CueAction::Clock {
                name: "Clock-2".into(),
                operation: CueClockOperation::Start,
            },
        ])
    );
    assert_eq!((shortcuts[2].id, shortcuts[2].enabled), (9, false));
    assert_eq!(
        shortcuts[2].action,
        ShortcutAction::Cue {
            list: 2,
            operation: ShortcutCueOperation::Go { cue: Some(4) },
        }
    );
    assert_eq!(shortcuts[3].action, ShortcutAction::Script { script: 1 });

    let parsed = PresetVirtualInputs::from_document(
        project.ptz_presets_document().expect("merged document"),
    )
    .unwrap();
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed.get(&preset_id("cam-a", 1)).unwrap().name, "Target A");
    let wide = parsed.get(&preset_id("cam-b", 2)).unwrap();
    assert_eq!(
        (wide.name.as_str(), wide.thumbnail.as_deref(), wide.enabled),
        ("Wide", Some("asset://wide.png"), true)
    );
    assert_eq!(parsed.get(&preset_id("cam-c", 3)).unwrap().name, "Target C");

    assert!(project.validate().is_ok());
    target_store.save(&appended).unwrap();
    assert_eq!(target_store.load().unwrap(), appended);

    let empty_store = temp.store("empty-target.freemix");
    let empty_target = stored(empty_project(9, "Empty target"));
    empty_store.save(&empty_target).unwrap();
    let (inherited, inherited_report) = empty_store
        .append_project(&empty_target, &source_store)
        .unwrap();
    assert_eq!(
        inherited.project().ptz_presets_document(),
        Some(source_ptz_document.as_str())
    );
    assert_eq!(inherited_report.skipped.ptz_presets, 0);
}

#[allow(clippy::too_many_lines)]
#[test]
fn append_carries_animation_presets_alert_rules_favorites_and_live_lan() {
    use fm_model::{
        AudioBus, Output, PlaylistEntry, PlaylistLoop, PlaylistTransition, PlaylistTransitionKind,
        StartupPolicy, StingerAudioPolicy, StingerConfig, StingerMissingMediaFallback,
        StingerSlotNumber, TransitionEffect, TransitionFavorite, TransitionFavorites,
    };
    use fm_types::alert_rules::{AlertRuleSetting, HealthAlertRule};
    use fm_types::live_lan::{LiveLanConfig, LiveLanSource};
    use fm_types::reel::{ReelClip, ReelSpec};
    use fm_types::replay::ReplaySettings;

    let simulated = |id: u128, name: &str| Input {
        id: input_id(id),
        name: name.into(),
        kind: InputKind::Simulated(fm_model::SimulatedInput::new(
            fm_model::SimulatedVideo::Solid(fm_model::SolidColor::new(1, 2, 3, 255)),
            fm_model::SimulatedAudio::Silence,
        )),
        required_capabilities: Vec::new(),
    };
    let bus_id = |value: u128| fm_types::BusId::new(nonzero(value));
    let output_id = |value: u128| fm_types::OutputId::new(nonzero(value));
    let stinger = |slot: u8, media: InputId| {
        StingerConfig::new(
            StingerSlotNumber::new(slot).unwrap(),
            media,
            false,
            2,
            StingerAudioPolicy::Muted,
            StingerMissingMediaFallback::Cut,
        )
    };
    let favorite = |effect, frames| TransitionFavorite::new(effect, frames).unwrap();

    let temp = TestDirectory::new("append-settings");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");

    let mut target = empty_project(1, "Target");
    target.add_input(simulated(1, "Target input"));
    target.add_audio_bus(AudioBus {
        id: bus_id(10),
        name: "Bus".into(),
        sends: Vec::new(),
    });
    target.add_scene(Scene {
        id: scene_id(20),
        name: "Target Main".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![layer("cam", SourceRef::Input(input_id(1)))],
        animation: fm_model::SceneAnimation::default(),
    });
    target.add_output(Output {
        id: output_id(30),
        name: "Program".into(),
        video_source: scene_id(20),
        audio_source: bus_id(10),
        startup: StartupPolicy::Stopped,
        required_capabilities: Vec::new(),
    });
    target.set_stinger(stinger(1, input_id(1)));
    target
        .set_alert_rule(AlertRuleSetting {
            trigger_milli: 800,
            clear_milli: 600,
            ..AlertRuleSetting::default_for(HealthAlertRule::CpuSaturated)
        })
        .unwrap();
    let target = stored(target);
    target_store.save(&target).unwrap();

    let mut source = empty_project(2, "Source");
    source.add_input(simulated(10, "Source input"));
    source.add_audio_bus(AudioBus {
        id: bus_id(50),
        name: "Source bus".into(),
        sends: Vec::new(),
    });
    source.add_scene(Scene {
        id: scene_id(60),
        name: "Source Main".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![layer("cam", SourceRef::Input(input_id(10)))],
        animation: fm_model::SceneAnimation::default(),
    });
    source.add_output(Output {
        id: output_id(70),
        name: "Source output".into(),
        video_source: scene_id(60),
        audio_source: bus_id(50),
        startup: StartupPolicy::Stopped,
        required_capabilities: Vec::new(),
    });
    source.set_stinger(stinger(1, input_id(10)));
    source.set_transition_favorites(TransitionFavorites::new([
        favorite(
            TransitionEffect::Stinger(StingerSlotNumber::new(1).unwrap()),
            10,
        ),
        favorite(TransitionEffect::Fade, 20),
        favorite(TransitionEffect::Wipe, 30),
        favorite(TransitionEffect::Fly, 40),
    ]));
    source
        .set_live_lan(LiveLanConfig {
            enabled: true,
            source: LiveLanSource::Output(output_id(70)),
            max_viewers: 3,
            pin: None,
        })
        .unwrap();
    source
        .set_alert_rule(AlertRuleSetting {
            trigger_milli: 900,
            clear_milli: 700,
            ..AlertRuleSetting::default_for(HealthAlertRule::CpuSaturated)
        })
        .unwrap();
    source
        .set_alert_rule(AlertRuleSetting {
            enabled: false,
            ..AlertRuleSetting::default_for(HealthAlertRule::DiskLow)
        })
        .unwrap();
    source.set_playlist(fm_model::Playlist {
        loop_mode: PlaylistLoop::All,
        entries: vec![PlaylistEntry {
            id: 5,
            input: input_id(10),
            duration_frames: 100,
            follow_media: false,
            transition: PlaylistTransition {
                kind: PlaylistTransitionKind::Stinger,
                duration_frames: 10,
                stinger_slot: Some(1),
            },
            enabled: true,
        }],
        ..fm_model::Playlist::default()
    });
    source
        .set_replay(ReplaySettings {
            sources: vec![input_id(10)],
            retention_seconds: 120,
            auto_return: Some(10),
            ..ReplaySettings::default()
        })
        .unwrap();
    source
        .set_reel(ReelSpec {
            id: 7,
            name: "Highlights".into(),
            clips: vec![ReelClip {
                event: 1,
                angle: input_id(10),
                trim_in_frames: 0,
                trim_out_frames: 0,
                speed_percent: 100,
                reverse: false,
                dissolve_frames: 0,
            }],
            music: None,
        })
        .unwrap();
    let source = stored(source);
    source_store.save(&source).unwrap();

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert_eq!(
        report.stingers,
        [(stinger(1, input_id(10)).slot, stinger(2, input_id(10)).slot)]
    );
    assert_eq!(
        report.skipped,
        SkippedContent {
            alert_rules: 1,
            ..SkippedContent::default()
        }
    );
    assert_eq!(report.playlist_entries, [(5, 1)]);
    assert_eq!(report.reels, [(7, 1)]);

    let project = appended.project();
    let playlist = project.playlist();
    assert_eq!(playlist.loop_mode, PlaylistLoop::All);
    assert_eq!(playlist.entries.len(), 1);
    assert_eq!(playlist.entries[0].id, 1);
    assert_eq!(playlist.entries[0].input, input_id(2));
    assert_eq!(
        playlist.entries[0].transition,
        PlaylistTransition {
            kind: PlaylistTransitionKind::Stinger,
            duration_frames: 10,
            stinger_slot: Some(2),
        }
    );
    assert_eq!(project.replay().sources, [input_id(2)]);
    assert_eq!(project.replay().retention_seconds, 120);
    assert_eq!(project.replay().auto_return, Some(10));
    assert_eq!(project.reels().len(), 1);
    assert_eq!(
        (project.reels()[0].id, project.reels()[0].name.as_str()),
        (1, "Highlights")
    );
    assert_eq!(project.reels()[0].clips.len(), 1);
    assert_eq!(project.reels()[0].clips[0].angle, input_id(2));
    assert_eq!(project.reels()[0].clips[0].event, 1);
    let favorites = project.transition_favorites().slots();
    assert_eq!(
        favorites[0].effect(),
        TransitionEffect::Stinger(StingerSlotNumber::new(2).unwrap())
    );
    assert_eq!(favorites[0].duration_frames(), 10);
    assert_eq!(favorites[1].effect(), TransitionEffect::Fade);
    assert_eq!(favorites[3].duration_frames(), 40);
    let network = project.live_lan();
    assert!(network.enabled);
    assert_eq!(network.source, LiveLanSource::Output(output_id(31)));
    assert_eq!(network.max_viewers, 3);
    let rules = project.alert_rules();
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].rule, HealthAlertRule::CpuSaturated);
    assert_eq!((rules[0].trigger_milli, rules[0].clear_milli), (800, 600));
    assert_eq!(rules[1].rule, HealthAlertRule::DiskLow);
    assert!(!rules[1].enabled);
    assert!(project.validate().is_ok());
    target_store.save(&appended).unwrap();
    assert_eq!(target_store.load().unwrap(), appended);
}

#[test]
#[allow(clippy::too_many_lines)]
fn append_remaps_input_categories_and_lifecycles() {
    use fm_model::{InputCategory, InputCategoryId, InputColorLabel, InputLifecycle};

    let simulated = |id: u128, name: &str| Input {
        id: input_id(id),
        name: name.into(),
        kind: InputKind::Simulated(fm_model::SimulatedInput::new(
            fm_model::SimulatedVideo::Solid(fm_model::SolidColor::new(1, 2, 3, 255)),
            fm_model::SimulatedAudio::Silence,
        )),
        required_capabilities: Vec::new(),
    };
    let category = |value: u32| InputCategoryId::new(value).unwrap();

    let temp = TestDirectory::new("append-input-lifecycle");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");

    let mut target = empty_project(1, "Target");
    target.add_input(simulated(1, "Target input"));
    target
        .set_input_categories(vec![InputCategory::new(category(1), "Talent")])
        .unwrap();
    target
        .set_input_lifecycle(
            input_id(1),
            InputLifecycle {
                category: Some(category(1)),
                color: Some(InputColorLabel::Blue),
                paused: false,
                closed: false,
            },
        )
        .unwrap();
    let target = stored(target);
    target_store.save(&target).unwrap();

    let mut source = empty_project(2, "Source");
    for (id, name) in [(10, "Source A"), (11, "Source B"), (12, "Source C")] {
        source.add_input(simulated(id, name));
    }
    source
        .set_input_categories(vec![
            InputCategory::new(category(1), "Talent"),
            InputCategory::new(category(2), "Camera"),
        ])
        .unwrap();
    source
        .set_input_lifecycle(
            input_id(10),
            InputLifecycle {
                category: Some(category(2)),
                color: Some(InputColorLabel::Green),
                paused: true,
                closed: false,
            },
        )
        .unwrap();
    source
        .set_input_lifecycle(
            input_id(11),
            InputLifecycle {
                category: Some(category(1)),
                color: Some(InputColorLabel::Orange),
                paused: false,
                closed: true,
            },
        )
        .unwrap();
    let source = stored(source);
    source_store.save(&source).unwrap();

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert_eq!(
        report.inputs,
        [
            (input_id(10), input_id(2)),
            (input_id(11), input_id(3)),
            (input_id(12), input_id(4)),
        ]
    );
    assert_eq!(
        report.input_categories,
        [(category(1), category(2)), (category(2), category(3))]
    );
    assert_eq!(
        report.renamed_input_categories,
        [RenamedEntity {
            source_id: category(1),
            from: "Talent".into(),
            to: "Talent (2)".into(),
        }]
    );

    let project = appended.project();
    assert_eq!(
        project
            .input_categories()
            .iter()
            .map(|category| (category.id.get(), category.name.as_str()))
            .collect::<Vec<_>>(),
        [(1, "Talent"), (2, "Talent (2)"), (3, "Camera"),]
    );
    assert_eq!(
        project.input_lifecycle(input_id(1)),
        InputLifecycle {
            category: Some(category(1)),
            color: Some(InputColorLabel::Blue),
            paused: false,
            closed: false,
        }
    );
    assert_eq!(
        project.input_lifecycle(input_id(2)),
        InputLifecycle {
            category: Some(category(3)),
            color: Some(InputColorLabel::Green),
            paused: true,
            closed: false,
        }
    );
    assert_eq!(
        project.input_lifecycle(input_id(3)),
        InputLifecycle {
            category: Some(category(2)),
            color: Some(InputColorLabel::Orange),
            paused: false,
            closed: true,
        }
    );
    assert!(project.input_lifecycle(input_id(4)).is_default());
    assert!(project.validate().is_ok());
    target_store.save(&appended).unwrap();
    assert_eq!(target_store.load().unwrap(), appended);
}

#[allow(clippy::too_many_lines)]
#[test]
fn append_remaps_secondary_mixes_logical_outputs_and_display_outputs() {
    use fm_model::{
        AudioBus, LogicalAudioMap, LogicalMultiViewCell, LogicalOutputConfig, LogicalOutputSlot,
        LogicalOutputSource, LogicalOverlayPolicy, MixNumber, Output, SecondaryMixConfig,
        SecondaryMixSource, StartupPolicy,
    };
    use fm_types::display::{DisplayOutputConfig, DisplayOutputSlot, DisplayOutputSource};
    use fm_types::{BusId, OutputId};

    let simulated = |id: u128, name: &str| Input {
        id: input_id(id),
        name: name.into(),
        kind: InputKind::Simulated(fm_model::SimulatedInput::new(
            fm_model::SimulatedVideo::Solid(fm_model::SolidColor::new(1, 2, 3, 255)),
            fm_model::SimulatedAudio::Silence,
        )),
        required_capabilities: Vec::new(),
    };
    let bus_id = |value: u128| BusId::new(nonzero(value));
    let output_id = |value: u128| OutputId::new(nonzero(value));
    let mix = |number: u8| MixNumber::new(number).unwrap();
    let slot = |number: u8| LogicalOutputSlot::new(number).unwrap();

    let temp = TestDirectory::new("append-show-routing");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");

    let mut target = empty_project(1, "Target");
    target.add_input(simulated(1, "Target A"));
    target.add_input(simulated(2, "Target B"));
    target.add_audio_bus(AudioBus {
        id: bus_id(10),
        name: "Bus".into(),
        sends: Vec::new(),
    });
    target.add_scene(Scene {
        id: scene_id(20),
        name: "Target Main".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![layer("cam", SourceRef::Input(input_id(1)))],
        animation: fm_model::SceneAnimation::default(),
    });
    target.add_output(Output {
        id: output_id(30),
        name: "Program".into(),
        video_source: scene_id(20),
        audio_source: bus_id(10),
        startup: StartupPolicy::Stopped,
        required_capabilities: Vec::new(),
    });
    target
        .set_secondary_mix(SecondaryMixConfig::output_only(
            mix(2),
            "Target mix",
            SecondaryMixSource::Input(input_id(1)),
        ))
        .unwrap();
    target
        .set_logical_output(
            slot(1),
            Some(LogicalOutputConfig::program(slot(1), output_id(30))),
        )
        .unwrap();
    target
        .set_display_output(
            DisplayOutputSlot::new(2).unwrap(),
            DisplayOutputConfig::program_on(fm_types::display::DisplaySelector::Name(
                "Shared".into(),
            )),
        )
        .unwrap();
    let target = stored(target);
    target_store.save(&target).unwrap();

    let mut source = empty_project(2, "Source");
    source.add_input(simulated(10, "Source A"));
    source.add_input(simulated(11, "Source B"));
    source.add_audio_bus(AudioBus {
        id: bus_id(50),
        name: "Source bus".into(),
        sends: Vec::new(),
    });
    source.add_scene(Scene {
        id: scene_id(60),
        name: "Source Main".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![layer("cam", SourceRef::Input(input_id(10)))],
        animation: fm_model::SceneAnimation::default(),
    });
    for (id, name) in [(70, "Program A"), (71, "Program B")] {
        source.add_output(Output {
            id: output_id(id),
            name: name.into(),
            video_source: scene_id(60),
            audio_source: bus_id(50),
            startup: StartupPolicy::Stopped,
            required_capabilities: Vec::new(),
        });
    }
    source
        .set_secondary_mix(SecondaryMixConfig::preview_program(
            mix(2),
            "Clean",
            SecondaryMixSource::Input(input_id(10)),
            SecondaryMixSource::Input(input_id(11)),
        ))
        .unwrap();
    source
        .set_secondary_mix(SecondaryMixConfig::output_only(
            mix(3),
            "Nested",
            SecondaryMixSource::Mix(mix(2)),
        ))
        .unwrap();
    source
        .set_logical_output(
            slot(1),
            Some(LogicalOutputConfig {
                slot: slot(1),
                output: output_id(70),
                source: LogicalOutputSource::Mix(3),
                overlays: LogicalOverlayPolicy::Clean,
                audio: LogicalAudioMap::Bus(bus_id(50)),
            }),
        )
        .unwrap();
    source
        .set_logical_output(
            slot(2),
            Some(LogicalOutputConfig {
                slot: slot(2),
                output: output_id(71),
                source: LogicalOutputSource::MultiView(vec![
                    LogicalMultiViewCell::Program,
                    LogicalMultiViewCell::Input(input_id(11)),
                    LogicalMultiViewCell::Mix(2),
                    LogicalMultiViewCell::Output(slot(1)),
                ]),
                overlays: LogicalOverlayPolicy::All,
                audio: LogicalAudioMap::Master,
            }),
        )
        .unwrap();
    source
        .set_display_output(
            DisplayOutputSlot::new(1).unwrap(),
            DisplayOutputConfig::program_on(fm_types::display::DisplaySelector::Name(
                "Shared".into(),
            )),
        )
        .unwrap();
    let mut side =
        DisplayOutputConfig::program_on(fm_types::display::DisplaySelector::Name("Side".into()));
    side.source = DisplayOutputSource::Output(output_id(70));
    source
        .set_display_output(DisplayOutputSlot::new(2).unwrap(), side)
        .unwrap();
    let source = stored(source);
    source_store.save(&source).unwrap();

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert_eq!(report.secondary_mixes, [(mix(2), mix(3)), (mix(3), mix(4))]);
    assert_eq!(
        report.logical_outputs,
        [(slot(1), slot(2)), (slot(2), slot(3))]
    );
    assert_eq!(
        report.display_outputs,
        [(
            DisplayOutputSlot::new(2).unwrap(),
            DisplayOutputSlot::new(1).unwrap()
        )]
    );
    assert_eq!(
        report.skipped,
        SkippedContent {
            display_outputs: 1,
            ..SkippedContent::default()
        }
    );

    let project = appended.project();
    let mixes = project.secondary_mixes();
    assert_eq!(mixes.len(), 3);
    assert_eq!(
        (mixes[0].number, mixes[0].name.as_str()),
        (mix(2), "Target mix")
    );
    assert_eq!((mixes[1].number, mixes[1].name.as_str()), (mix(3), "Clean"));
    assert_eq!(mixes[1].program, SecondaryMixSource::Input(input_id(3)));
    assert_eq!(
        mixes[1].preview,
        Some(SecondaryMixSource::Input(input_id(4)))
    );
    assert_eq!(mixes[2].number, mix(4));
    assert_eq!(mixes[2].program, SecondaryMixSource::Mix(mix(3)));

    let logical = project.logical_outputs();
    assert_eq!(logical.len(), 3);
    assert_eq!(logical[0].slot, slot(1));
    assert_eq!(logical[0].output, output_id(30));
    assert_eq!(logical[1].slot, slot(2));
    assert_eq!(logical[1].output, output_id(31));
    assert_eq!(logical[1].source, LogicalOutputSource::Mix(4));
    assert_eq!(logical[1].overlays, LogicalOverlayPolicy::Clean);
    assert_eq!(logical[1].audio, LogicalAudioMap::Bus(bus_id(11)));
    assert_eq!(logical[2].slot, slot(3));
    assert_eq!(logical[2].output, output_id(32));
    assert_eq!(
        logical[2].source,
        LogicalOutputSource::MultiView(vec![
            LogicalMultiViewCell::Program,
            LogicalMultiViewCell::Input(input_id(4)),
            LogicalMultiViewCell::Mix(3),
            LogicalMultiViewCell::Output(slot(2)),
        ])
    );

    let shared = project
        .display_output(DisplayOutputSlot::new(2).unwrap())
        .unwrap();
    assert_eq!(shared.source, DisplayOutputSource::Program);
    let side = project
        .display_output(DisplayOutputSlot::new(1).unwrap())
        .unwrap();
    assert_eq!(
        side.display,
        fm_types::display::DisplaySelector::Name("Side".into())
    );
    assert_eq!(side.source, DisplayOutputSource::Output(output_id(31)));
    assert!(project.validate().is_ok());
    target_store.save(&appended).unwrap();
    assert_eq!(target_store.load().unwrap(), appended);
}

#[test]
fn append_carries_a_main_mix_when_the_target_has_none() {
    use fm_model::{GradeSource, MainMix, ProjectGrading};

    let temp = TestDirectory::new("append-main-mix");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");

    let mut target = empty_project(1, "Target");
    target.add_input(media(1, "Target", "asset://target.mov"));
    let target = stored(target);
    target_store.save(&target).unwrap();
    write_asset(&target_store, "target.mov", b"target");

    let mut source = empty_project(2, "Source");
    source.add_input(media(10, "Source A", "asset://a.mov"));
    source.add_input(media(11, "Source B", "asset://b.mov"));
    source.set_main_mix(MainMix::new(input_id(10), input_id(11)));
    let mut grading = ProjectGrading::default();
    grading
        .set_program(Some(GradeSource::Inline(Box::new(fm_grade::Grade {
            exposure_millistops: 200,
            ..fm_grade::Grade::IDENTITY
        }))))
        .unwrap();
    source.set_grading(grading);
    let source = stored(source);
    source_store.save(&source).unwrap();
    write_asset(&source_store, "a.mov", b"a");
    write_asset(&source_store, "b.mov", b"b");

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert!(!report.skipped.main_mix);
    assert!(!report.skipped.program_grade);
    let main_mix = appended.project().main_mix().unwrap();
    assert_eq!(
        (main_mix.desired_program, main_mix.desired_preview),
        (input_id(2), input_id(3))
    );
    assert_eq!(
        appended.project().grading().program,
        Some(GradeSource::Inline(Box::new(fm_grade::Grade {
            exposure_millistops: 200,
            ..fm_grade::Grade::IDENTITY
        })))
    );
    assert!(appended.project().validate().is_ok());
}

// ---------------------------------------------------------------------------
// Media import
// ---------------------------------------------------------------------------

#[test]
fn media_import_dedupes_identical_files_and_never_overwrites() {
    let temp = TestDirectory::new("import");
    let store = temp.store("show.freemix");
    write(&temp.path("a/clip.mov"), b"first");
    write(&temp.path("b/clip.mov"), b"second");
    // A device name and a `?` cannot be file names on Windows, so these
    // source files exist only elsewhere (the import renames them anyway).
    let foreign_names = cfg!(unix);
    if foreign_names {
        write(&temp.path("c/CON.mov"), b"device");
        write(&temp.path("d/what?.mov"), b"query");
    }

    let first = store.import_media_file(&temp.path("a/clip.mov")).unwrap();
    assert_eq!(first.asset_uri, "asset://clip.mov");
    assert_eq!(first.disposition, AssetDisposition::Copied { bytes: 5 });
    let again = store.import_media_file(&temp.path("a/clip.mov")).unwrap();
    assert_eq!(again.asset_uri, "asset://clip.mov");
    assert_eq!(again.disposition, AssetDisposition::Reused);
    let second = store.import_media_file(&temp.path("b/clip.mov")).unwrap();
    assert_eq!(second.asset_uri, "asset://clip-2.mov");
    if foreign_names {
        assert_eq!(
            store
                .import_media_file(&temp.path("c/CON.mov"))
                .unwrap()
                .asset_uri,
            "asset://_CON.mov"
        );
        assert_eq!(
            store
                .import_media_file(&temp.path("d/what?.mov"))
                .unwrap()
                .asset_uri,
            "asset://what_.mov"
        );
    }
    assert_eq!(
        fs::read(store.resolve_asset_uri("asset://clip.mov").unwrap()).unwrap(),
        b"first"
    );
    assert_eq!(
        fs::read(store.resolve_asset_uri("asset://clip-2.mov").unwrap()).unwrap(),
        b"second"
    );
    assert!(matches!(
        store.import_media_file(&temp.path("a")),
        Err(BundleError::NotRegularFile(_))
    ));
    assert!(matches!(
        store.import_media_file(&temp.path("absent.mov")),
        Err(BundleError::Io(_))
    ));
    let expected: &[&str] = if foreign_names {
        &["_CON.mov", "clip-2.mov", "clip.mov", "what_.mov"]
    } else {
        &["clip-2.mov", "clip.mov"]
    };
    assert_eq!(tree(&store.assets_root()), expected);
}

#[cfg(target_os = "linux")]
#[test]
fn media_import_converts_non_utf8_names_to_valid_keys() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};

    let temp = TestDirectory::new("import-non-utf8");
    let store = temp.store("show.freemix");
    let source = temp.0.join(OsStr::from_bytes(b"caf\xe9.mov"));
    fs::write(&source, b"bytes").unwrap();

    let imported = store.import_media_file(&source).unwrap();
    assert_eq!(imported.asset_uri, "asset://caf_.mov");
    assert_eq!(
        fs::read(store.resolve_asset_uri(&imported.asset_uri).unwrap()).unwrap(),
        b"bytes"
    );
}

// ---------------------------------------------------------------------------
// Missing-media relink
// ---------------------------------------------------------------------------

#[test]
#[allow(clippy::too_many_lines)] // one end-to-end relink scenario
fn relink_plan_is_deterministic_ranked_and_applies_only_unambiguous_matches() {
    let temp = TestDirectory::new("relink");
    let store = temp.store("show.freemix");
    let project = stored(media_project(
        1,
        &[
            (1, "asset://moved/a.mov"),
            (2, "asset://b.mov"),
            (3, "asset://c.mov"),
            (4, "asset://d.mov"),
            (5, "asset://none.mov"),
            (6, "asset://../e.mov"),
            (7, "asset://ok.mov"),
        ],
    ));
    store.save(&project).unwrap();
    write_asset(&store, "ok.mov", b"ok");
    write_asset(&store, "elsewhere/a.mov", b"a");
    let first = temp.path("first");
    let second = temp.path("second");
    write(&second.join("b.mov"), b"b-shallow-but-lower-priority");
    write(&first.join("deep/b.mov"), b"b");
    write(&first.join("x/c.mov"), b"c-one");
    write(&first.join("y/c.mov"), b"c-two");
    write(&first.join("p/d.mov"), b"d");
    write(&first.join("q/d.mov"), b"d");
    write(&first.join("e.mov"), b"e");

    let search = RelinkSearch::new(vec![first.clone(), second]);
    let plan = store.plan_media_relink(&project, &search).unwrap();
    assert_eq!(plan, store.plan_media_relink(&project, &search).unwrap());
    assert!(!plan.search_truncated);
    let summary = plan
        .entries
        .iter()
        .map(|entry| (entry.input_id, entry.reason, entry.resolution.clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        summary,
        [
            (
                input_id(1),
                AssetAuditReason::MissingAsset,
                RelinkResolution::RewriteUri {
                    asset_uri: "asset://elsewhere/a.mov".into(),
                },
            ),
            (
                input_id(2),
                AssetAuditReason::MissingAsset,
                RelinkResolution::Import {
                    source: first.join("deep/b.mov"),
                    bytes: 1,
                },
            ),
            (
                input_id(3),
                AssetAuditReason::MissingAsset,
                RelinkResolution::Ambiguous {
                    candidates: vec![first.join("x/c.mov"), first.join("y/c.mov")],
                },
            ),
            (
                input_id(4),
                AssetAuditReason::MissingAsset,
                RelinkResolution::Import {
                    source: first.join("p/d.mov"),
                    bytes: 1,
                },
            ),
            (
                input_id(5),
                AssetAuditReason::MissingAsset,
                RelinkResolution::NotFound,
            ),
            (
                input_id(6),
                AssetAuditReason::InvalidUri,
                RelinkResolution::Unrelinkable,
            ),
        ]
    );

    let outcome = store.apply_media_relink(&project, &plan).unwrap();
    assert_eq!(outcome.relinked, [input_id(1), input_id(2), input_id(4)]);
    assert_eq!(outcome.unresolved, [input_id(3), input_id(5), input_id(6)]);
    assert_eq!(outcome.imported_bytes, 2);
    assert_eq!(uri_of(&outcome.project, 1), "asset://elsewhere/a.mov");
    assert_eq!(uri_of(&outcome.project, 2), "asset://b.mov");
    assert_eq!(
        fs::read(store.resolve_asset_uri("asset://b.mov").unwrap()).unwrap(),
        b"b"
    );
    store.save(&outcome.project).unwrap();
    let reopened = store.load().unwrap();
    assert_eq!(
        store
            .audit_assets(&reopened)
            .iter()
            .map(|issue| issue.input_id)
            .collect::<Vec<_>>(),
        [input_id(3), input_id(5), input_id(6)]
    );
    // `..` never lets a relink write outside the assets directory.
    assert!(!store.root().join("e.mov").exists());
}

#[test]
fn relink_matches_persisted_asset_hash_regardless_of_name() {
    let temp = TestDirectory::new("relink-hash");
    let store = temp.store("show.freemix");
    let project = stored(media_project(1, &[(1, "asset://original.mov")]));
    write_asset(&store, "original.mov", b"payload");
    store.save(&project).unwrap();
    let metadata = fs::read_to_string(store.root().join(".asset-fingerprints")).unwrap();
    assert!(
        metadata.contains("freemix-asset-fingerprints 1"),
        "{metadata}"
    );
    assert!(metadata.contains("entry 7 "), "{metadata}");
    assert!(metadata.ends_with("asset://original.mov\n"), "{metadata}");

    fs::remove_file(store.assets_root().join("original.mov")).unwrap();
    let search = temp.path("search");
    write(&search.join("original.mov"), b"PAYLOAD");
    write(&search.join("renamed.mov"), b"payload");
    let plan = store
        .plan_media_relink(&project, &RelinkSearch::new(vec![search.clone()]))
        .unwrap();
    assert_eq!(
        plan.entries[0].resolution,
        RelinkResolution::Import {
            source: search.join("renamed.mov"),
            bytes: 7,
        }
    );
    let outcome = store.apply_media_relink(&project, &plan).unwrap();
    assert_eq!(outcome.relinked, [input_id(1)]);
    assert_eq!(
        fs::read(store.assets_root().join("original.mov")).unwrap(),
        b"payload"
    );
}

#[test]
fn relink_apply_rejects_stale_plans_and_occupied_keys() {
    let temp = TestDirectory::new("relink-stale");
    let store = temp.store("show.freemix");
    let project = stored(media_project(1, &[(1, "asset://b.mov")]));
    store.save(&project).unwrap();
    write(&temp.path("search/b.mov"), b"found");
    let search = RelinkSearch::new(vec![temp.path("search")]);
    let plan = store.plan_media_relink(&project, &search).unwrap();

    let mut changed = project.project().clone();
    changed
        .relink_media_input(input_id(1), "asset://other.mov".into())
        .unwrap();
    let changed = project.with_project(changed).unwrap();
    assert!(matches!(
        store.apply_media_relink(&changed, &plan),
        Err(BundleError::StalePlan { input }) if input == input_id(1)
    ));

    write_asset(&store, "b.mov", b"different");
    assert!(matches!(
        store.apply_media_relink(&project, &plan),
        Err(BundleError::Collision { key }) if key == "b.mov"
    ));
    assert_eq!(
        fs::read(store.assets_root().join("b.mov")).unwrap(),
        b"different"
    );

    // An identical occupant is accepted as already relinked.
    fs::write(store.assets_root().join("b.mov"), b"found").unwrap();
    let outcome = store.apply_media_relink(&project, &plan).unwrap();
    assert_eq!(outcome.relinked, [input_id(1)]);
    assert_eq!(outcome.imported_bytes, 0);

    // A source that changed size since planning is stale.
    fs::remove_file(store.assets_root().join("b.mov")).unwrap();
    fs::write(temp.path("search/b.mov"), b"grown since the plan").unwrap();
    assert!(matches!(
        store.apply_media_relink(&project, &plan),
        Err(BundleError::StalePlan { .. })
    ));
}

#[test]
#[allow(clippy::too_many_lines)] // append and relink progress/cancel in one fixture
fn append_and_relink_report_progress_and_cancel_cleanly() {
    let temp = TestDirectory::new("append-relink-progress");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");
    let target = stored(empty_project(1, "Target"));
    target_store.save(&target).unwrap();
    let source = stored(media_project(
        2,
        &[(10, "asset://a.mov"), (11, "asset://b.mov")],
    ));
    source_store.save(&source).unwrap();
    write_asset(&source_store, "a.mov", b"a");
    write_asset(&source_store, "b.mov", b"b");

    let mut append = RecordedProgress {
        events: Vec::new(),
        cancel_after_copy: None,
        cancel_after_relink: None,
        cancelled: false,
    };
    let (appended, report) = target_store
        .append_project_controlled(&target, &source_store, &mut append)
        .unwrap();
    assert_eq!(report.assets.len(), 2);
    assert_eq!(
        append.events,
        [
            BundleProgress {
                phase: BundlePhase::Copying,
                assets_done: 0,
                assets_total: 2,
                bytes_copied: 0,
            },
            BundleProgress {
                phase: BundlePhase::Copying,
                assets_done: 1,
                assets_total: 2,
                bytes_copied: 1,
            },
            BundleProgress {
                phase: BundlePhase::Copying,
                assets_done: 2,
                assets_total: 2,
                bytes_copied: 2,
            },
            BundleProgress {
                phase: BundlePhase::Appending,
                assets_done: 2,
                assets_total: 2,
                bytes_copied: 2,
            },
            BundleProgress {
                phase: BundlePhase::Complete,
                assets_done: 2,
                assets_total: 2,
                bytes_copied: 2,
            },
        ]
    );
    assert_eq!(appended.project().inputs().len(), 2);

    let cancel_target_store = temp.store("cancel-target.freemix");
    let cancel_target = stored(empty_project(3, "Cancel target"));
    cancel_target_store.save(&cancel_target).unwrap();
    let mut cancel_append = RecordedProgress {
        events: Vec::new(),
        cancel_after_copy: Some(1),
        cancel_after_relink: None,
        cancelled: false,
    };
    assert!(matches!(
        cancel_target_store.append_project_controlled(
            &cancel_target,
            &source_store,
            &mut cancel_append,
        ),
        Err(BundleError::Cancelled)
    ));
    assert_eq!(
        cancel_append
            .events
            .iter()
            .map(|event| (event.phase, event.assets_done))
            .collect::<Vec<_>>(),
        [(BundlePhase::Copying, 0), (BundlePhase::Copying, 1),]
    );
    assert_eq!(cancel_target_store.load().unwrap(), cancel_target);

    let relink_store = temp.store("relink.freemix");
    let missing = media_project(4, &[(1, "asset://a.mov"), (2, "asset://b.mov")]);
    let missing = stored(missing);
    relink_store.save(&missing).unwrap();
    let search = temp.path("search");
    write(&search.join("a.mov"), b"a");
    write(&search.join("b.mov"), b"b");
    let search = RelinkSearch::new(vec![search]);
    let mut plan_progress = RecordedProgress {
        events: Vec::new(),
        cancel_after_copy: None,
        cancel_after_relink: None,
        cancelled: false,
    };
    let plan = relink_store
        .plan_media_relink_controlled(&missing, &search, &mut plan_progress)
        .unwrap();
    assert_eq!(plan.entries.len(), 2);
    assert_eq!(
        plan_progress
            .events
            .iter()
            .map(|event| (event.phase, event.assets_done, event.assets_total))
            .collect::<Vec<_>>(),
        [
            (BundlePhase::Scanning, 0, 2),
            (BundlePhase::Scanning, 1, 2),
            (BundlePhase::Scanning, 2, 2),
        ]
    );

    let mut apply_progress = RecordedProgress {
        events: Vec::new(),
        cancel_after_copy: None,
        cancel_after_relink: None,
        cancelled: false,
    };
    let outcome = relink_store
        .apply_media_relink_controlled(&missing, &plan, &mut apply_progress)
        .unwrap();
    assert_eq!(outcome.relinked.len(), 2);
    assert_eq!(
        apply_progress.events,
        [
            BundleProgress {
                phase: BundlePhase::Relinking,
                assets_done: 1,
                assets_total: 2,
                bytes_copied: 1,
            },
            BundleProgress {
                phase: BundlePhase::Relinking,
                assets_done: 2,
                assets_total: 2,
                bytes_copied: 2,
            },
            BundleProgress {
                phase: BundlePhase::Complete,
                assets_done: 2,
                assets_total: 2,
                bytes_copied: 2,
            },
        ]
    );

    let cancel_relink_store = temp.store("cancel-relink.freemix");
    cancel_relink_store.save(&missing).unwrap();
    let mut cancel_relink = RecordedProgress {
        events: Vec::new(),
        cancel_after_copy: None,
        cancel_after_relink: Some(1),
        cancelled: false,
    };
    assert!(matches!(
        cancel_relink_store.apply_media_relink_controlled(&missing, &plan, &mut cancel_relink),
        Err(BundleError::Cancelled)
    ));
    assert_eq!(
        cancel_relink
            .events
            .iter()
            .map(|event| (event.phase, event.assets_done))
            .collect::<Vec<_>>(),
        [(BundlePhase::Relinking, 1)]
    );
    assert!(cancel_relink_store.assets_root().join("a.mov").exists());
    assert!(!cancel_relink_store.assets_root().join("b.mov").exists());
}

#[test]
fn relink_plan_digests_detect_same_size_changes_and_folder_ambiguity() {
    let temp = TestDirectory::new("relink-digests");
    let store = temp.store("show.freemix");
    let project = stored(media_project(1, &[(1, "asset://clip.mov")]));
    store.save(&project).unwrap();
    write(&temp.path("file-search/clip.mov"), b"aaaa");
    let file_search = RelinkSearch::new(vec![temp.path("file-search")]);
    let first = store.plan_media_relink(&project, &file_search).unwrap();
    assert!(matches!(
        first.entries[0].resolution,
        RelinkResolution::Import { ref source, bytes: 4 }
            if source == &temp.path("file-search/clip.mov")
    ));
    let first_digest = first.entries[0].content_digest.expect("file digest");
    write(&temp.path("file-search/clip.mov"), b"bbbb");
    let second = store.plan_media_relink(&project, &file_search).unwrap();
    let second_digest = second.entries[0].content_digest.expect("file digest");
    assert_ne!(first_digest, second_digest);
    assert!(matches!(
        store.apply_media_relink(&project, &first),
        Err(BundleError::StalePlan { input }) if input == input_id(1)
    ));
    let outcome = store.apply_media_relink(&project, &second).unwrap();
    assert_eq!(outcome.relinked, [input_id(1)]);
    assert_eq!(
        fs::read(store.assets_root().join("clip.mov")).unwrap(),
        b"bbbb"
    );

    let mut slides = empty_project(2, "Slides");
    slides.add_input(Input {
        id: input_id(2),
        name: "Slides".into(),
        kind: InputKind::Slideshow(fm_types::still::SlideshowConfig::new(
            fm_types::still::SlideshowSource::Folder {
                asset_uri: "asset://slides".into(),
            },
        )),
        required_capabilities: Vec::new(),
    });
    let slides = stored(slides);
    store.save(&slides).unwrap();
    write(&temp.path("folder-search/x/slides/one.png"), b"one");
    write(&temp.path("folder-search/y/slides/one.png"), b"ONE");
    let folder_search = RelinkSearch::new(vec![temp.path("folder-search")]);
    let ambiguous = store.plan_media_relink(&slides, &folder_search).unwrap();
    assert_eq!(
        ambiguous.entries[0].resolution,
        RelinkResolution::Ambiguous {
            candidates: vec![
                temp.path("folder-search/x/slides"),
                temp.path("folder-search/y/slides"),
            ],
        }
    );
    assert!(ambiguous.entries[0].content_digest.is_none());

    write(&temp.path("folder-search/y/slides/one.png"), b"one");
    let folder = store.plan_media_relink(&slides, &folder_search).unwrap();
    assert!(matches!(
        folder.entries[0].resolution,
        RelinkResolution::ImportFolder { ref source, bytes: 3 }
            if source == &temp.path("folder-search/x/slides")
    ));
    let folder_digest = folder.entries[0].content_digest.expect("folder digest");
    write(&temp.path("folder-search/x/slides/one.png"), b"ONE");
    write(&temp.path("folder-search/y/slides/one.png"), b"ONE");
    let changed = store.plan_media_relink(&slides, &folder_search).unwrap();
    let changed_digest = changed.entries[0].content_digest.expect("folder digest");
    assert_ne!(folder_digest, changed_digest);
    assert!(matches!(
        store.apply_media_relink(&slides, &folder),
        Err(BundleError::StalePlan { input }) if input == input_id(2)
    ));
    let outcome = store.apply_media_relink(&slides, &changed).unwrap();
    assert_eq!(outcome.relinked, [input_id(2)]);
    assert_eq!(
        fs::read(store.assets_root().join("slides/one.png")).unwrap(),
        b"ONE"
    );
}

#[test]
fn a_missing_slideshow_folder_is_relinked_as_a_folder() {
    let temp = TestDirectory::new("relink-folder");
    let store = temp.store("show.freemix");
    let mut project = empty_project(1, "Show");
    project.add_input(Input {
        id: input_id(1),
        name: "Slides".into(),
        kind: InputKind::Slideshow(fm_types::still::SlideshowConfig::new(
            fm_types::still::SlideshowSource::Folder {
                asset_uri: "asset://slides".into(),
            },
        )),
        required_capabilities: Vec::new(),
    });
    let project = stored(project);
    store.save(&project).unwrap();
    // A same-named folder holding pictures is imported whole; a same-named
    // folder without pictures is not a candidate.
    write(&temp.path("search/slides/one.png"), b"one");
    write(&temp.path("search/slides/two.png"), b"two");
    write(&temp.path("search/other/notes.txt"), b"not a picture");
    let search = RelinkSearch::new(vec![temp.path("search")]);
    let plan = store.plan_media_relink(&project, &search).unwrap();
    assert_eq!(
        plan.entries[0].resolution,
        RelinkResolution::ImportFolder {
            source: temp.path("search/slides"),
            bytes: 6,
        }
    );
    let outcome = store.apply_media_relink(&project, &plan).unwrap();
    assert_eq!(outcome.relinked, [input_id(1)]);
    assert_eq!(
        fs::read(store.assets_root().join("slides/one.png")).unwrap(),
        b"one"
    );
    assert_eq!(
        fs::read(store.assets_root().join("slides/two.png")).unwrap(),
        b"two"
    );
    assert!(
        store
            .resolve_asset_folder("asset://slides")
            .is_ok_and(|path| path.is_dir())
    );
}

#[test]
fn relink_search_is_bounded() {
    let temp = TestDirectory::new("relink-bounded");
    let store = temp.store("show.freemix");
    let project = stored(media_project(1, &[(1, "asset://deep.mov")]));
    store.save(&project).unwrap();
    write(&temp.path("search/1/2/3/deep.mov"), b"deep");

    let mut search = RelinkSearch::new(vec![temp.path("search")]);
    search.max_depth = 2;
    let plan = store.plan_media_relink(&project, &search).unwrap();
    assert_eq!(plan.entries[0].resolution, RelinkResolution::NotFound);

    search.max_depth = 3;
    let plan = store.plan_media_relink(&project, &search).unwrap();
    assert!(matches!(
        plan.entries[0].resolution,
        RelinkResolution::Import { .. }
    ));

    search.max_entries = 2;
    let plan = store.plan_media_relink(&project, &search).unwrap();
    assert!(plan.search_truncated);
    assert_eq!(plan.entries[0].resolution, RelinkResolution::NotFound);

    assert!(matches!(
        store.plan_media_relink(&project, &RelinkSearch::new(vec![temp.path("absent")])),
        Err(BundleError::Io(_))
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn relink_search_ignores_symlinked_directories_and_tolerates_non_utf8_names() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _, os::unix::fs::symlink};

    let temp = TestDirectory::new("relink-links");
    let store = temp.store("show.freemix");
    let project = stored(media_project(
        1,
        &[(1, "asset://hidden.mov"), (2, "asset://linked.mov")],
    ));
    store.save(&project).unwrap();
    let search_root = temp.path("search");
    fs::create_dir(&search_root).unwrap();
    // A directory loop and a symlinked directory are not descended into.
    symlink(&search_root, search_root.join("loop")).unwrap();
    write(&temp.path("elsewhere/hidden.mov"), b"hidden");
    symlink(temp.path("elsewhere"), search_root.join("dir-link")).unwrap();
    // A symlinked file is a candidate; its target's bytes are imported.
    write(&temp.path("real.mov"), b"linked");
    symlink(temp.path("real.mov"), search_root.join("linked.mov")).unwrap();
    // A non-UTF-8 name neither matches nor breaks the search.
    fs::write(search_root.join(OsStr::from_bytes(b"linked\xff.mov")), b"x").unwrap();

    let plan = store
        .plan_media_relink(&project, &RelinkSearch::new(vec![search_root.clone()]))
        .unwrap();
    assert_eq!(plan.entries[0].resolution, RelinkResolution::NotFound);
    assert_eq!(
        plan.entries[1].resolution,
        RelinkResolution::Import {
            source: search_root.join("linked.mov"),
            bytes: 6,
        }
    );
    let outcome = store.apply_media_relink(&project, &plan).unwrap();
    let imported = store.assets_root().join("linked.mov");
    assert!(fs::symlink_metadata(&imported).unwrap().is_file());
    assert_eq!(fs::read(imported).unwrap(), b"linked");
    assert_eq!(outcome.relinked, [input_id(2)]);
}

#[cfg(unix)]
#[test]
fn relink_import_refuses_a_key_directory_that_escapes_the_bundle() {
    let temp = TestDirectory::new("relink-escape");
    let store = temp.store("show.freemix");
    let project = stored(media_project(1, &[(1, "asset://sub/x.mov")]));
    store.save(&project).unwrap();
    fs::create_dir_all(store.assets_root()).unwrap();
    fs::create_dir(temp.path("outside")).unwrap();
    std::os::unix::fs::symlink(temp.path("outside"), store.assets_root().join("sub")).unwrap();
    write(&temp.path("search/x.mov"), b"x");

    let plan = store
        .plan_media_relink(&project, &RelinkSearch::new(vec![temp.path("search")]))
        .unwrap();
    assert!(matches!(
        plan.entries[0].resolution,
        RelinkResolution::Import { .. }
    ));
    assert!(matches!(
        store.apply_media_relink(&project, &plan),
        Err(BundleError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidInput
    ));
    assert_eq!(tree(&temp.path("outside")), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn relink_never_proposes_an_in_bundle_symlink_that_escapes_the_assets() {
    let temp = TestDirectory::new("relink-escaping-file-link");
    let store = temp.store("show.freemix");
    let project = stored(media_project(
        1,
        &[(1, "asset://clip.mov"), (2, "asset://other.mov")],
    ));
    store.save(&project).unwrap();
    write(&temp.path("outside/clip.mov"), b"outside");
    fs::create_dir_all(store.assets_root().join("links")).unwrap();
    std::os::unix::fs::symlink(
        temp.path("outside/clip.mov"),
        store.assets_root().join("links/clip.mov"),
    )
    .unwrap();
    write(&temp.path("search/other.mov"), b"other");

    let plan = store
        .plan_media_relink(&project, &RelinkSearch::new(vec![temp.path("search")]))
        .unwrap();
    assert_eq!(plan.entries[0].resolution, RelinkResolution::NotFound);
    // The unusable link does not block the other repair.
    let outcome = store.apply_media_relink(&project, &plan).unwrap();
    assert_eq!(outcome.relinked, [input_id(2)]);
    assert_eq!(outcome.unresolved, [input_id(1)]);
}

/// A process-unique layer id, so layers built by helpers never collide.
fn next_layer_id() -> fm_model::LayerId {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    fm_model::LayerId::new(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        .expect("layer ids start at one")
}

#[test]
fn append_keeps_scene_layer_grades_under_the_fresh_scene_ids() {
    use fm_model::{GradeSource, ProjectGrade, ProjectGrading, SceneLayerRef};

    let temp = TestDirectory::new("append-layer-grades");
    let target_store = temp.store("target.freemix");
    let source_store = temp.store("source.freemix");
    let mut target = media_project(1, &[(1, "asset://a.mov")]);
    target
        .add_scene_input_checked(scene_id(1), "Main".into(), input_id(2), "Main".into())
        .unwrap();
    let target = stored(target);
    target_store.save(&target).unwrap();
    write_asset(&target_store, "a.mov", b"a");

    // Source: scene 4 with two layers on input 1; layer one carries library
    // grade 3, layer two an inline grade on LUT 6.
    let mut source = media_project(2, &[(1, "asset://b.mov")]);
    let host = layer("host", SourceRef::Input(input_id(1)));
    let inset = layer("inset", SourceRef::Input(input_id(1)));
    let (host_id, inset_id) = (host.id, inset.id);
    source.add_scene(Scene {
        id: scene_id(4),
        name: "Two up".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![host, inset],
        animation: fm_model::SceneAnimation::default(),
    });
    let mut grading = ProjectGrading::default();
    grading.add_lut(film_lut(6)).unwrap();
    grading
        .insert_grade(
            None,
            ProjectGrade {
                id: grade_id(3),
                name: "Night".into(),
                grade: graded_with_lut(6, -100),
            },
        )
        .unwrap();
    grading
        .set_layer(
            SceneLayerRef::new(scene_id(4), host_id),
            Some(GradeSource::Library(grade_id(3))),
        )
        .unwrap();
    grading
        .set_layer(
            SceneLayerRef::new(scene_id(4), inset_id),
            Some(GradeSource::Inline(Box::new(graded_with_lut(6, 400)))),
        )
        .unwrap();
    source.set_grading(grading);
    source_store.save(&stored(source)).unwrap();
    write_asset(&source_store, "b.mov", b"b");
    source_store
        .write_lut_source(lut_id(6), &cube(0.5))
        .unwrap();

    let (appended, report) = target_store.append_project(&target, &source_store).unwrap();
    assert_eq!(report.scenes, [(scene_id(4), scene_id(2))]);
    assert_eq!(report.luts, [(lut_id(6), lut_id(1))]);
    assert_eq!(report.grades, [(grade_id(3), grade_id(1))]);
    let grading = appended.project().grading();
    assert_eq!(
        grading
            .layers
            .get(&SceneLayerRef::new(scene_id(2), host_id)),
        Some(&GradeSource::Library(grade_id(1)))
    );
    assert_eq!(
        grading
            .layers
            .get(&SceneLayerRef::new(scene_id(2), inset_id)),
        Some(&GradeSource::Inline(Box::new(graded_with_lut(1, 400))))
    );
    assert_eq!(grading.grades[0].grade, graded_with_lut(1, -100));
    assert!(appended.project().validate().is_ok());
}

/// A key/fill key (SW-008) takes its matte from another input: appending
/// a scene whose layer carries one remaps the key input with the layer's
/// source, so the appended key never reads the target's unrelated input
/// that happens to hold the source project's id.
#[test]
fn append_remaps_key_fill_key_inputs() {
    let temp = TestDirectory::new("append-key-fill");
    let store = temp.store("show.freemix");
    let mut project = media_project(1, &[(1, "asset://fill.mov"), (2, "asset://key.mov")]);
    let mut keyed = layer("keyed", SourceRef::Input(input_id(1)));
    keyed.key = Some(fm_model::LayerKey::Fill(fm_model::FillLayerKey::linear(
        input_id(2),
    )));
    project.add_scene(Scene {
        id: scene_id(1),
        name: "Keyed".into(),
        background: Rgba8::OPAQUE_BLACK,
        layers: vec![keyed],
        animation: fm_model::SceneAnimation::default(),
    });
    let project = stored(project);
    store.save(&project).unwrap();
    write_asset(&store, "fill.mov", b"fill");
    write_asset(&store, "key.mov", b"key");

    let (appended, report) = store.append_project(&project, &store).unwrap();
    assert_eq!(
        report.inputs,
        [(input_id(1), input_id(3)), (input_id(2), input_id(4))]
    );
    let scene = appended.project().scenes().last().unwrap();
    assert_ne!(scene.id, scene_id(1));
    assert_eq!(scene.layers[0].source, SourceRef::Input(input_id(3)));
    assert_eq!(
        scene.layers[0].key.and_then(fm_model::LayerKey::key_input),
        Some(input_id(4))
    );
    assert!(appended.project().validate().is_ok());
}
