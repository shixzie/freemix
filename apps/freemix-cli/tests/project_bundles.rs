//! End-to-end coverage of the local `.freemix` bundle commands.

use std::{
    fs,
    num::NonZeroU128,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use fm_model::InputKind;
use fm_persistence::{CURRENT_SCHEMA_VERSION, ProjectStore, RecentProjects, StoredProject};
use fm_types::InputId;

static TEST_ROOT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = TEST_ROOT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "freemix-cli-bundles-{}-{nonce}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_freemix-cli"))
        .args(arguments)
        .output()
        .unwrap()
}

fn assert_success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "process failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn assert_failure_contains(output: &Output, expected: &str) {
    assert!(
        !output.status.success(),
        "process unexpectedly succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(expected),
        "stderr did not contain `{expected}`: {stderr}"
    );
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn new_project(path: &Path, name: &str) {
    assert_success(&run(&["new", text(path), "--name", name]));
}

fn load(path: &Path) -> StoredProject {
    ProjectStore::new(path).unwrap().load().unwrap()
}

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn media_uri(project: &StoredProject, id: u128) -> String {
    let input = project
        .project()
        .inputs()
        .iter()
        .find(|candidate| candidate.id == input(id))
        .unwrap_or_else(|| panic!("input {id} is missing"));
    match &input.kind {
        InputKind::Media { asset_uri, .. } => asset_uri.clone(),
        other => panic!("input {id} is not media: {other:?}"),
    }
}

fn import(project: &Path, file: &Path, input: &str) {
    assert_success(&run(&[
        "project-import-media",
        text(project),
        text(file),
        "--input",
        input,
    ]));
}

#[test]
fn import_media_copies_into_assets_and_optionally_adds_an_input() {
    let root = TempRoot::new();
    let show = root.path("show.freemix");
    new_project(&show, "Show");
    let clip = root.path("Opening Clip.ppm");
    fs::write(&clip, b"clip-bytes").unwrap();

    let bare = assert_success(&run(&["project-import-media", text(&show), text(&clip)]));
    assert!(
        bare.contains("copied")
            && bare.contains("asset://Opening Clip.ppm")
            && bare.contains("bytes=10"),
        "{bare}"
    );
    assert_eq!(
        fs::read(show.join("assets/Opening Clip.ppm")).unwrap(),
        b"clip-bytes"
    );
    assert_eq!(load(&show).project().inputs().len(), 2);

    let again = assert_success(&run(&[
        "project-import-media",
        text(&show),
        text(&clip),
        "--input",
        "9",
        "--name",
        "Opener",
    ]));
    assert!(
        again.contains("reused identical asset://Opening Clip.ppm"),
        "{again}"
    );
    let stored = load(&show);
    assert_eq!(media_uri(&stored, 9), "asset://Opening Clip.ppm");
    assert_eq!(
        stored
            .project()
            .inputs()
            .iter()
            .find(|candidate| candidate.id == input(9))
            .unwrap()
            .name,
        "Opener"
    );

    let other = root.path("other").join("Opening Clip.ppm");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(&other, b"different").unwrap();
    import(&show, &other, "10");
    assert_eq!(media_uri(&load(&show), 10), "asset://Opening Clip-2.ppm");
    assert_eq!(
        fs::read(show.join("assets/Opening Clip.ppm")).unwrap(),
        b"clip-bytes"
    );

    let manifest = fs::read(show.join("project.json")).unwrap();
    assert_failure_contains(
        &run(&[
            "project-import-media",
            text(&show),
            text(&clip),
            "--input",
            "9",
        ]),
        "input 9 already exists",
    );
    assert_failure_contains(
        &run(&[
            "project-import-media",
            text(&show),
            text(&root.path("absent.ppm")),
        ]),
        "media import failed",
    );
    assert_failure_contains(
        &run(&["project-import-media", text(&show), text(&root.0)]),
        "is not a regular file",
    );
    assert_failure_contains(
        &run(&[
            "project-import-media",
            text(&show),
            text(&clip),
            "--name",
            "x",
        ]),
        "--name requires --input",
    );
    assert_eq!(fs::read(show.join("project.json")).unwrap(), manifest);

    let not_a_bundle = root.path("missing.freemix");
    assert!(
        !run(&["project-import-media", text(&not_a_bundle), text(&clip)])
            .status
            .success()
    );
    assert!(!not_a_bundle.exists());
}

#[test]
fn relink_previews_by_default_and_applies_only_with_flag() {
    let root = TempRoot::new();
    let show = root.path("show.freemix");
    new_project(&show, "Show");
    let clip = root.path("clip.ppm");
    fs::write(&clip, b"clip").unwrap();
    import(&show, &clip, "9");
    let lost = root.path("lost.ppm");
    fs::write(&lost, b"lost").unwrap();
    import(&show, &lost, "10");
    fs::remove_file(show.join("assets/clip.ppm")).unwrap();
    fs::remove_file(show.join("assets/lost.ppm")).unwrap();

    let search = root.path("search");
    fs::create_dir_all(search.join("nested")).unwrap();
    fs::write(search.join("nested/clip.ppm"), b"clip").unwrap();

    let audit = run(&["asset-audit", text(&show)]);
    assert!(!audit.status.success());

    let manifest = fs::read(show.join("project.json")).unwrap();
    let preview = assert_success(&run(&[
        "project-relink",
        text(&show),
        "--search",
        text(&search),
        "--progress",
    ]));
    assert!(
        preview.contains("input=9 asset=asset://clip.ppm reason=missing-asset import "),
        "{preview}"
    );
    assert!(
        preview.contains("progress phase=scanning copied=2/2"),
        "{preview}"
    );
    assert!(
        preview.contains("input=10 asset=asset://lost.ppm reason=missing-asset not-found"),
        "{preview}"
    );
    assert!(
        preview.contains("preview only; 1 of 2 input(s)"),
        "{preview}"
    );
    assert_eq!(fs::read(show.join("project.json")).unwrap(), manifest);
    assert!(!show.join("assets/clip.ppm").exists());

    let applied = assert_success(&run(&[
        "project-relink",
        text(&show),
        "--search",
        text(&search),
        "--apply",
        "--progress",
    ]));
    assert!(
        applied.contains("relinked=1 unresolved=1 imported_bytes=4"),
        "{applied}"
    );
    assert!(
        applied.contains("progress phase=relinking copied=2/2"),
        "{applied}"
    );
    assert_eq!(fs::read(show.join("assets/clip.ppm")).unwrap(), b"clip");

    fs::write(show.join("assets/lost.ppm"), b"lost").unwrap();
    let clean = assert_success(&run(&["project-relink", text(&show), "--apply"]));
    assert_eq!(clean.trim(), "project-relink: no unresolved media");
    assert_success(&run(&["asset-audit", text(&show)]));

    assert_failure_contains(
        &run(&[
            "project-relink",
            text(&show),
            "--search",
            text(&root.path("nowhere")),
        ]),
        "is not a directory",
    );
    assert_failure_contains(
        &run(&["project-relink", text(&show), "--bogus"]),
        "unknown option",
    );
}

#[test]
fn export_bundle_copies_referenced_media_and_never_overwrites() {
    let root = TempRoot::new();
    let show = root.path("show.freemix");
    new_project(&show, "Show");
    let clip = root.path("clip.ppm");
    fs::write(&clip, b"clip").unwrap();
    import(&show, &clip, "9");
    fs::write(show.join("assets/unused.ppm"), b"unused").unwrap();
    assert_success(&run(&["project-autosave", text(&show)]));

    let portable = root.path("portable.freemix");
    let exported = assert_success(&run(&[
        "project-export-bundle",
        text(&show),
        text(&portable),
    ]));
    assert!(exported.contains("assets=1 bytes=4"), "{exported}");
    assert!(
        exported.contains("asset asset://clip.ppm bytes=4"),
        "{exported}"
    );
    assert_eq!(load(&portable), load(&show));
    assert_eq!(fs::read(portable.join("assets/clip.ppm")).unwrap(), b"clip");
    assert!(!portable.join("assets/unused.ppm").exists());

    let progress_destination = root.path("portable-progress.freemix");
    let progress = assert_success(&run(&[
        "project-export-bundle",
        text(&show),
        text(&progress_destination),
        "--progress",
    ]));
    assert!(progress.contains("progress phase=scanning"), "{progress}");
    assert!(
        progress.contains("progress phase=copying copied=1/1 bytes=4"),
        "{progress}"
    );
    assert!(progress.contains("progress phase=complete"), "{progress}");
    assert_eq!(load(&progress_destination), load(&show));

    let cancel_file = root.path("cancel-export");
    fs::write(&cancel_file, b"stop").unwrap();
    let cancelled_destination = root.path("cancelled.freemix");
    let cancelled = run(&[
        "project-export-bundle",
        text(&show),
        text(&cancelled_destination),
        "--cancel-file",
        text(&cancel_file),
    ]);
    assert_failure_contains(&cancelled, "bundle operation cancelled");
    assert!(!cancelled_destination.exists());
    assert!(!portable.join("autosave").exists());

    let before = fs::read(portable.join("project.json")).unwrap();
    assert_failure_contains(
        &run(&["project-export-bundle", text(&show), text(&portable)]),
        "already exists and is never overwritten",
    );
    assert_eq!(fs::read(portable.join("project.json")).unwrap(), before);

    assert_failure_contains(
        &run(&[
            "project-export-bundle",
            text(&show),
            text(&show.join("nested.freemix")),
        ]),
        "lies inside the source bundle",
    );

    fs::remove_file(show.join("assets/clip.ppm")).unwrap();
    let broken = root.path("broken.freemix");
    let failure = run(&["project-export-bundle", text(&show), text(&broken)]);
    assert_failure_contains(&failure, "input=9 reason=missing-asset");
    assert_failure_contains(&failure, "project-relink");
    assert!(!broken.exists());
}

#[test]
fn template_instantiation_gets_fresh_identity_and_requires_a_name() {
    let root = TempRoot::new();
    let template = root.path("template.freemix");
    new_project(&template, "Template");
    let clip = root.path("bumper.ppm");
    fs::write(&clip, b"bumper").unwrap();
    import(&template, &clip, "9");
    assert_success(&run(&["cut", text(&template)]));

    let show = root.path("show.freemix");
    let created = assert_success(&run(&[
        "project-from-template",
        text(&template),
        text(&show),
        "--name",
        "Friday Show",
    ]));
    assert!(created.contains("name=\"Friday Show\""), "{created}");
    let source = load(&template);
    let fresh = load(&show);
    assert_ne!(fresh.project().id(), source.project().id());
    assert!(created.contains(&format!("project_id={}", fresh.project().id())));
    assert_eq!(fresh.project().name(), "Friday Show");
    assert_eq!(fresh.position().revision, 0);
    assert_eq!(fresh.idempotency_receipts(), []);
    assert_eq!(
        fresh.project().inputs().len(),
        source.project().inputs().len()
    );
    assert_eq!(fs::read(show.join("assets/bumper.ppm")).unwrap(), b"bumper");
    assert_eq!(load(&template), source);

    assert_failure_contains(
        &run(&[
            "project-from-template",
            text(&template),
            text(&root.path("x.freemix")),
        ]),
        "missing value for --name",
    );
    assert_failure_contains(
        &run(&[
            "project-from-template",
            text(&template),
            text(&root.path("x.freemix")),
            "--name",
            "  ",
        ]),
        "must not be blank",
    );
    assert_failure_contains(
        &run(&[
            "project-from-template",
            text(&template),
            text(&show),
            "--name",
            "Again",
        ]),
        "already exists",
    );
}

#[test]
fn append_remaps_inputs_copies_media_and_saves_the_target() {
    let root = TempRoot::new();
    let target = root.path("target.freemix");
    new_project(&target, "Target");
    let source = root.path("source.freemix");
    new_project(&source, "Source");
    let clip = root.path("guest.ppm");
    fs::write(&clip, b"guest").unwrap();
    import(&source, &clip, "9");
    assert_success(&run(&["cut", text(&target)]));
    let before = load(&target);

    let appended = assert_success(&run(&[
        "project-append",
        text(&target),
        text(&source),
        "--progress",
    ]));
    assert!(
        appended.contains("appended 3 input(s) and 0 scene(s)"),
        "{appended}"
    );
    assert!(appended.contains("progress phase=copying"), "{appended}");
    assert!(appended.contains("progress phase=appending"), "{appended}");
    assert!(appended.contains("progress phase=complete"), "{appended}");
    assert!(appended.contains("input 9 -> 5"), "{appended}");
    assert!(
        appended.contains("renamed input 1: \"Input 1\" -> \"Input 1 (2)\""),
        "{appended}"
    );
    assert!(
        appended.contains("asset asset://guest.ppm -> asset://guest.ppm copied bytes=5"),
        "{appended}"
    );
    assert!(appended.contains("main_mix=true"), "{appended}");

    let after = load(&target);
    assert_eq!(after.project().id(), before.project().id());
    assert_eq!(after.position(), before.position());
    assert_eq!(after.runtime_routing(), before.runtime_routing());
    assert_eq!(after.project().inputs().len(), 5);
    assert_eq!(media_uri(&after, 5), "asset://guest.ppm");
    assert_eq!(fs::read(target.join("assets/guest.ppm")).unwrap(), b"guest");
    assert_success(&run(&["asset-audit", text(&target)]));
    assert_success(&run(&["status", text(&target)]));

    let manifest = fs::read(target.join("project.json")).unwrap();
    assert_failure_contains(
        &run(&[
            "project-append",
            text(&target),
            text(&root.path("absent.freemix")),
        ]),
        "append failed",
    );
    assert_eq!(fs::read(target.join("project.json")).unwrap(), manifest);
}

#[test]
fn autosave_rotates_and_recover_reports_then_restores() {
    let root = TempRoot::new();
    let show = root.path("show.freemix");
    new_project(&show, "Show");

    let empty = assert_success(&run(&["project-recover", text(&show)]));
    assert!(empty.contains("0 autosave generation(s)"), "{empty}");
    assert!(empty.contains("no usable autosave"), "{empty}");
    assert_failure_contains(
        &run(&["project-recover", text(&show), "--restore"]),
        "no usable autosave to restore",
    );

    for _ in 0..3 {
        assert_success(&run(&["project-autosave", text(&show), "--keep", "2"]));
    }
    let names: Vec<String> = {
        let mut names: Vec<String> = fs::read_dir(show.join("autosave"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    assert_eq!(
        names,
        [
            "autosave-00000000000000000002.json",
            "autosave-00000000000000000003.json"
        ]
    );
    assert_failure_contains(
        &run(&["project-autosave", text(&show), "--keep", "0"]),
        "outside 1..=64",
    );

    let saved = load(&show);
    assert_success(&run(&["project-rename", text(&show), "Edited"]));
    fs::write(
        show.join("autosave/autosave-00000000000000000004.json"),
        b"{ damaged",
    )
    .unwrap();

    let report = assert_success(&run(&["project-recover", text(&show)]));
    assert!(report.contains("3 autosave generation(s)"), "{report}");
    assert!(
        report.contains("rejected generation=4 reason=unreadable"),
        "{report}"
    );
    assert!(
        report.contains("recoverable generation=3 revision=0"),
        "{report}"
    );
    assert!(report.contains("differs_from_manifest=true"), "{report}");
    assert!(report.contains("rerun with --restore"), "{report}");
    assert_eq!(load(&show).project().name(), "Edited");

    let restored = assert_success(&run(&["project-recover", text(&show), "--restore"]));
    assert!(
        restored.contains("restored generation 3 to project.json"),
        "{restored}"
    );
    assert_eq!(load(&show), saved);

    let unchanged = assert_success(&run(&["project-recover", text(&show), "--restore"]));
    assert!(unchanged.contains("nothing restored"), "{unchanged}");

    // A corrupt manifest is recoverable when no journal exists.
    fs::write(show.join("project.json"), b"not json").unwrap();
    let corrupt = assert_success(&run(&["project-recover", text(&show), "--restore"]));
    assert!(corrupt.contains("manifest unusable"), "{corrupt}");
    assert_eq!(load(&show), saved);
}

#[test]
fn recover_refuses_to_restore_behind_the_journal_checkpoint() {
    let root = TempRoot::new();
    let show = root.path("show.freemix");
    new_project(&show, "Show");
    assert_success(&run(&["project-autosave", text(&show)]));
    assert_success(&run(&["cut", text(&show)]));
    assert_success(&run(&["journal-recover", text(&show)]));
    let manifest = fs::read(show.join("project.json")).unwrap();

    assert_failure_contains(
        &run(&["project-recover", text(&show), "--restore"]),
        "older than the journal checkpoint revision 1",
    );
    assert_eq!(fs::read(show.join("project.json")).unwrap(), manifest);
}

#[test]
fn recent_projects_record_list_prune_and_remove() {
    let root = TempRoot::new();
    let recent = root.path("state/recent.json");
    let first = root.path("first.freemix");
    let second = root.path("second.freemix");
    new_project(&first, "First");
    new_project(&second, "Second");

    let empty = assert_success(&run(&["recent-projects", text(&recent)]));
    assert_eq!(empty.trim(), "recent-projects: none");
    assert!(!recent.exists());

    assert_success(&run(&["recent-projects-add", text(&recent), text(&first)]));
    assert_success(&run(&["recent-projects-add", text(&recent), text(&second)]));
    let relative_alias = first.join("..").join("first.freemix");
    assert_success(&run(&[
        "recent-projects-add",
        text(&recent),
        text(&relative_alias),
    ]));
    let listed = assert_success(&run(&["recent-projects", text(&recent)]));
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), 2, "{listed}");
    assert!(lines[0].contains("name=\"First\""), "{listed}");
    assert!(lines[0].ends_with("status=available"), "{listed}");
    assert!(lines[1].contains("name=\"Second\""), "{listed}");

    let capped = assert_success(&run(&[
        "recent-projects-add",
        text(&recent),
        text(&second),
        "--capacity",
        "1",
    ]));
    assert!(capped.contains("1 of 1 entries"), "{capped}");
    assert_success(&run(&["recent-projects-add", text(&recent), text(&first)]));

    fs::remove_dir_all(&second).unwrap();
    let listed = assert_success(&run(&["recent-projects", text(&recent)]));
    assert!(
        listed.lines().nth(1).unwrap().contains("name=\"Second\"")
            && listed.lines().nth(1).unwrap().ends_with("status=missing"),
        "{listed}"
    );

    let pruned = assert_success(&run(&["recent-projects-prune", text(&recent)]));
    assert!(pruned.contains("removed 1 unavailable entry"), "{pruned}");
    let listed = assert_success(&run(&["recent-projects", text(&recent)]));
    assert_eq!(listed.lines().count(), 1, "{listed}");

    assert_success(&run(&[
        "recent-projects-remove",
        text(&recent),
        text(&first),
    ]));
    assert_eq!(
        assert_success(&run(&["recent-projects", text(&recent)])).trim(),
        "recent-projects: none"
    );
    assert_failure_contains(
        &run(&["recent-projects-remove", text(&recent), text(&first)]),
        "is not in the recent-projects list",
    );
    assert_failure_contains(
        &run(&[
            "recent-projects-add",
            text(&recent),
            text(&root.path("absent.freemix")),
        ]),
        "error:",
    );
    assert_failure_contains(
        &run(&[
            "recent-projects-add",
            text(&recent),
            text(&first),
            "--capacity",
            "0",
        ]),
        "capacity 0 is outside 1..=100",
    );

    fs::write(&recent, b"{\"contract\":\"other\"}").unwrap();
    assert!(!run(&["recent-projects", text(&recent)]).status.success());
}

#[test]
fn recent_projects_cli_refuses_a_held_lock_and_cleans_stale_temps() {
    let root = TempRoot::new();
    let recent = root.path("state/recent.json");
    let show = root.path("show.freemix");
    new_project(&show, "Show");

    let lock = RecentProjects::lock(&recent).unwrap();
    assert_failure_contains(
        &run(&["recent-projects-add", text(&recent), text(&show)]),
        "locked by another process",
    );
    assert_failure_contains(
        &run(&["recent-projects-remove", text(&recent), text(&show)]),
        "locked by another process",
    );
    assert_failure_contains(
        &run(&["recent-projects-prune", text(&recent)]),
        "locked by another process",
    );
    assert!(!recent.exists());
    drop(lock);

    let stale = root.path("state/.recent.json.tmp-123-1");
    fs::write(&stale, b"partial").unwrap();
    assert_success(&run(&["recent-projects-add", text(&recent), text(&show)]));
    assert!(!stale.exists());
    let listed = assert_success(&run(&["recent-projects", text(&recent)]));
    assert!(listed.contains("name=\"Show\""), "{listed}");
}

#[test]
fn settings_export_and_import_preview_the_project() {
    let root = TempRoot::new();
    let show = root.path("show.freemix");
    new_project(&show, "Settings show");
    let export = root.path("settings.json");
    let out = assert_success(&run(&["settings-export", text(&show), text(&export)]));
    assert_eq!(out.trim(), "settings-export: 7 entries");
    let json = fs::read_to_string(&export).unwrap();
    assert!(
        json.contains("\"contract\": \"freemix.settings-export\""),
        "{json}"
    );
    assert!(json.contains("\"format.frame_rate.numerator\""), "{json}");
    let preview = assert_success(&run(&["settings-import", text(&show), text(&export)]));
    assert_eq!(
        preview.trim(),
        "settings-import: 0 added, 0 changed, 0 removed; nothing applied"
    );
    let changed = json.replace(
        "\"format.audio.channel_count\": {\"integer\": 2}",
        "\"format.audio.channel_count\": {\"integer\": 3}",
    );
    assert_ne!(changed, json);
    let changed_path = root.path("changed.json");
    fs::write(&changed_path, changed).unwrap();
    let preview = assert_success(&run(&["settings-import", text(&show), text(&changed_path)]));
    assert!(
        preview.contains("changed format.audio.channel_count"),
        "{preview}"
    );
    assert!(
        preview.contains("settings-import: 0 added, 1 changed, 0 removed; nothing applied"),
        "{preview}"
    );
}

#[test]
fn title_design_check_validates_a_designer_document() {
    let root = TempRoot::new();
    let design = root.path("empty.fmdesign");
    let document = format!(
        r##"{{
  "contract": "freemix.title-design",
  "schema_version": {CURRENT_SCHEMA_VERSION},
  "id": 1,
  "name": "Empty",
  "width": 64,
  "height": 32,
  "background": "#00000000",
  "fields": [],
  "nodes": [],
  "roots": [],
  "children": [],
  "animation": {{"timebase": "30/1", "revision": 0, "in_frames": 0, "out_frames": 0, "tracks": []}}
}}"##
    );
    fs::write(&design, document).unwrap();
    let out = assert_success(&run(&["title-design-check", text(&design)]));
    assert_eq!(
        out.trim(),
        "title-design: id=1 name=Empty nodes=0 roots=0 fields=0"
    );
    fs::write(&design, "{\"contract\": \"nope\"}").unwrap();
    assert!(!run(&["title-design-check", text(&design)]).status.success());
}

/// A `.fmtitle` source document with two fields and no font: a number and a
/// color.
const ROW_TITLE_SOURCE: &str = r##"{
  "schema_version": 117,
  "template": {
    "id": 7,
    "name": "Score bar",
    "width": 1920,
    "height": 1080,
    "background": "#00000000",
    "fields": [
      {"id": 2, "name": "Bar color", "default": {"type": "color", "value": "#112233FF"}},
      {"id": 1, "name": "Score", "default": {"type": "number", "value": -4}}
    ],
    "elements": [
      {"id": 1, "name": "Bar", "bounds": {"x": 0, "y": 900, "width": 1920, "height": 120}, "z_index": 0, "visible": true, "style": {"fill": "#ffffffff", "background": null, "opacity": 255, "font": null, "alignment": {"horizontal": "start", "vertical": "start"}}, "color_field": 2, "kind": {"type": "rectangle"}}
    ],
    "animation": {"timebase": "30/1", "revision": 0, "in_frames": 0, "out_frames": 0, "tracks": []}
  },
  "fonts": [],
  "clocks": []
}
"##;

fn title_fields(project: &StoredProject, id: u128) -> (u64, Vec<fm_model::TitleFieldEntry>) {
    let input = project
        .project()
        .inputs()
        .iter()
        .find(|candidate| candidate.id == input(id))
        .expect("title input exists");
    match &input.kind {
        InputKind::Title(title) => (title.field_revision, title.fields.clone()),
        other => panic!("input {id} is {other:?}, not a title"),
    }
}

#[test]
fn title_apply_row_writes_a_mapped_row_into_the_project() {
    let root = TempRoot::new();
    let show = root.path("row.freemix");
    new_project(&show, "Row");
    let template = root.path("score-bar.fmtitle");
    fs::write(&template, ROW_TITLE_SOURCE).unwrap();
    assert_success(&run(&[
        "title-input-add",
        text(&show),
        "--id",
        "9",
        "--name",
        "Score bar",
        "--template",
        text(&template),
    ]));

    let row = root.path("row.json");
    fs::write(&row, r##"{"Score": "12", "Bar color": "#ABCDEF"}"##).unwrap();
    let out = assert_success(&run(&["title-apply-row", text(&show), "9", text(&row)]));
    assert_eq!(
        out.lines().last(),
        Some("title-apply-row: input=9 fields=2 revision=1")
    );
    let (revision, fields) = title_fields(&load(&show), 9);
    assert_eq!(revision, 1);
    assert_eq!(fields[0].id.get().get(), 1);
    assert_eq!(fields[0].value, fm_model::TitleFieldValue::Number(12));
    assert_eq!(fields[0].revision, 1);
    assert_eq!(fields[1].id.get().get(), 2);
    assert_eq!(
        fields[1].value,
        fm_model::TitleFieldValue::Color(fm_model::Rgba8::new(0xab, 0xcd, 0xef, 0xff))
    );

    // --preview reports the change without saving it.
    fs::write(&row, r#"{"Score": 13}"#).unwrap();
    let out = assert_success(&run(&[
        "title-apply-row",
        text(&show),
        "9",
        text(&row),
        "--preview",
    ]));
    assert!(out.contains("would-change \"Score\""), "{out}");
    assert!(out.contains("title-apply-row: input=9 preview"), "{out}");
    let (revision, fields) = title_fields(&load(&show), 9);
    assert_eq!(revision, 1);
    assert_eq!(fields[0].value, fm_model::TitleFieldValue::Number(12));

    // A field that fails coercion refuses the whole row and saves nothing.
    let manifest = fs::read(show.join("project.json")).unwrap();
    fs::write(&row, r#"{"Score": "twelve"}"#).unwrap();
    let refused = run(&["title-apply-row", text(&show), "9", text(&row)]);
    assert_failure_contains(&refused, "field(s) failed");
    assert_eq!(fs::read(show.join("project.json")).unwrap(), manifest);

    // A row key that names no template field is refused before any update.
    fs::write(&row, r#"{"Nope": 1}"#).unwrap();
    assert_failure_contains(
        &run(&["title-apply-row", text(&show), "9", text(&row)]),
        "does not define",
    );

    // --keep-live applies the fields that mapped and keeps the failed one.
    fs::write(&row, r##"{"Score": "twelve", "Bar color": "#010203"}"##).unwrap();
    let out = assert_success(&run(&[
        "title-apply-row",
        text(&show),
        "9",
        text(&row),
        "--keep-live",
    ]));
    assert!(out.contains("field \"Score\" coercion-error"), "{out}");
    let (revision, fields) = title_fields(&load(&show), 9);
    assert_eq!(revision, 2);
    assert_eq!(fields[0].value, fm_model::TitleFieldValue::Number(12));
    assert_eq!(fields[0].revision, 1);
    assert_eq!(
        fields[1].value,
        fm_model::TitleFieldValue::Color(fm_model::Rgba8::new(0x01, 0x02, 0x03, 0xff))
    );
    assert_eq!(fields[1].revision, 2);
}

#[test]
fn title_apply_row_reads_a_chosen_table_row() {
    let root = TempRoot::new();
    let show = root.path("table-row.freemix");
    new_project(&show, "Table row");
    let template = root.path("score-bar.fmtitle");
    fs::write(&template, ROW_TITLE_SOURCE).unwrap();
    assert_success(&run(&[
        "title-input-add",
        text(&show),
        "--id",
        "9",
        "--name",
        "Score bar",
        "--template",
        text(&template),
    ]));

    let table = root.path("rows.csv");
    fs::write(&table, "Score,Bar color\n10,#112233\n14,#445566\n").unwrap();
    let out = assert_success(&run(&[
        "title-apply-row",
        text(&show),
        "9",
        text(&table),
        "--row",
        "2",
    ]));
    assert_eq!(
        out.lines().last(),
        Some("title-apply-row: input=9 fields=2 revision=1")
    );
    let (revision, fields) = title_fields(&load(&show), 9);
    assert_eq!(revision, 1);
    assert_eq!(fields[0].value, fm_model::TitleFieldValue::Number(14));
    assert_eq!(
        fields[1].value,
        fm_model::TitleFieldValue::Color(fm_model::Rgba8::new(0x44, 0x55, 0x66, 0xff))
    );

    // A row past the table refuses before saving anything.
    let manifest = fs::read(show.join("project.json")).unwrap();
    assert_failure_contains(
        &run(&[
            "title-apply-row",
            text(&show),
            "9",
            text(&table),
            "--row",
            "3",
        ]),
        "has no data row 3",
    );
    assert_eq!(fs::read(show.join("project.json")).unwrap(), manifest);
}

fn crawl_document() -> String {
    use fm_titles::{
        Alignment, Bounds, Color, CrawlConfig, CrawlItemSnapshot, CrawlLogoSnapshot, CrawlMode,
        CrawlSnapshot, CrawlSpeed, FontStyle,
    };
    CrawlSnapshot {
        config: CrawlConfig {
            mode: CrawlMode::Crawl,
            bounds: Bounds {
                x: 0,
                y: 900,
                width: 1_920,
                height: 120,
            },
            speed: CrawlSpeed::new(120, 1).unwrap(),
            frame_rate: fm_types::FrameRate::new(30, 1).unwrap(),
            start_frame: 0,
            separator: " | ".into(),
            gap_px: 16,
            font: FontStyle {
                family: "Inter".into(),
                size_px: 48,
            },
            fill: Color::new(255, 255, 255, 255),
            background: None,
            opacity: 255,
            alignment: Alignment::default(),
        },
        items: vec![
            CrawlItemSnapshot {
                text: "Old".into(),
                fill: None,
                logo: Some(CrawlLogoSnapshot {
                    asset: "asset://logos/news.png".into(),
                    width_px: 32,
                }),
            },
            CrawlItemSnapshot {
                text: "Gone".into(),
                fill: Some(Color::new(255, 0, 0, 255)),
                logo: None,
            },
        ],
    }
    .to_document()
}

#[test]
fn crawl_apply_table_replaces_item_texts_from_one_column() {
    let root = TempRoot::new();
    let show = root.path("crawl-table.freemix");
    new_project(&show, "Crawl table");
    let template = root.path("score-bar.fmtitle");
    fs::write(&template, ROW_TITLE_SOURCE).unwrap();
    assert_success(&run(&[
        "title-input-add",
        text(&show),
        "--id",
        "9",
        "--name",
        "Crawl title",
        "--template",
        text(&template),
    ]));
    let document = root.path("crawl.txt");
    fs::write(&document, crawl_document()).unwrap();
    assert_success(&run(&["crawl-import", text(&show), "9", text(&document)]));

    let table = root.path("headlines.csv");
    fs::write(
        &table,
        "Headline,Other\nFirst,one\nSecond,two\nThird,three\n",
    )
    .unwrap();
    let out = assert_success(&run(&[
        "crawl-apply-table",
        text(&show),
        "9",
        text(&table),
        "--field",
        "Headline",
    ]));
    assert_eq!(
        out.lines().last(),
        Some("crawl-apply-table: input=9 items=3")
    );

    let exported = assert_success(&run(&["crawl-export", text(&show), "9"]));
    let snapshot = fm_titles::CrawlSnapshot::from_document(&exported).unwrap();
    assert_eq!(
        snapshot
            .items
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>(),
        ["First", "Second", "Third"]
    );
    assert_eq!(
        snapshot.items[0].logo.as_ref().unwrap().asset,
        "asset://logos/news.png"
    );
    assert_eq!(
        snapshot.items[1].fill,
        Some(fm_titles::Color::new(255, 0, 0, 255))
    );
    assert!(snapshot.items[2].logo.is_none());

    let manifest = fs::read(show.join("project.json")).unwrap();
    assert_failure_contains(
        &run(&[
            "crawl-apply-table",
            text(&show),
            "9",
            text(&table),
            "--field",
            "Nope",
        ]),
        "has no field `Nope`",
    );
    assert_eq!(fs::read(show.join("project.json")).unwrap(), manifest);
}

#[test]
fn title_apply_row_and_crawl_table_read_html_and_feeds() {
    let root = TempRoot::new();
    let show = root.path("web-table-row.freemix");
    new_project(&show, "Web table row");
    let template = root.path("score-bar.fmtitle");
    fs::write(&template, ROW_TITLE_SOURCE).unwrap();
    assert_success(&run(&[
        "title-input-add",
        text(&show),
        "--id",
        "9",
        "--name",
        "Score bar",
        "--template",
        text(&template),
    ]));

    let html = root.path("rows.html");
    fs::write(
        &html,
        "<table><tr><th>Score</th><th>Bar color</th></tr><tr><td>21</td><td>#102030</td></tr></table>",
    )
    .unwrap();
    let out = assert_success(&run(&["title-apply-row", text(&show), "9", text(&html)]));
    assert_eq!(
        out.lines().last(),
        Some("title-apply-row: input=9 fields=2 revision=1")
    );
    let (_, fields) = title_fields(&load(&show), 9);
    assert_eq!(fields[0].value, fm_model::TitleFieldValue::Number(21));
    assert_eq!(
        fields[1].value,
        fm_model::TitleFieldValue::Color(fm_model::Rgba8::new(0x10, 0x20, 0x30, 0xff))
    );

    let document = root.path("crawl.txt");
    fs::write(&document, crawl_document()).unwrap();
    assert_success(&run(&["crawl-import", text(&show), "9", text(&document)]));
    let feed = root.path("headlines.rss");
    fs::write(
        &feed,
        "<rss version=\"2.0\"><channel><item><title>First headline</title></item><item><title>Second headline</title></item></channel></rss>",
    )
    .unwrap();
    let out = assert_success(&run(&[
        "crawl-apply-table",
        text(&show),
        "9",
        text(&feed),
        "--field",
        "title",
    ]));
    assert_eq!(
        out.lines().last(),
        Some("crawl-apply-table: input=9 items=2")
    );
    let exported = assert_success(&run(&["crawl-export", text(&show), "9"]));
    let snapshot = fm_titles::CrawlSnapshot::from_document(&exported).unwrap();
    assert_eq!(
        snapshot
            .items
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>(),
        ["First headline", "Second headline"]
    );
}

#[test]
fn input_media_list_import_appends_playlist_files() {
    let root = TempRoot::new();
    let show = root.path("list.freemix");
    new_project(&show, "List");
    assert_success(&run(&[
        "media-input-add",
        text(&show),
        "9",
        "Clip",
        "asset://clip.mkv",
    ]));
    let store = ProjectStore::new(&show).unwrap();
    let stored = store.load().unwrap();
    let mut project = stored.project().clone();
    project.set_media_lists(
        [(
            input(9),
            fm_model::MediaList::new(
                vec![fm_model::MediaListItem::new(1, "asset://clip.mkv")],
                fm_model::MediaListOptions::default(),
            )
            .unwrap(),
        )]
        .into_iter()
        .collect(),
    );
    store.save(&stored.with_project(project).unwrap()).unwrap();

    let first = root.path("first.mp4");
    fs::write(&first, b"one").unwrap();
    let clips = root.path("clips");
    fs::create_dir_all(&clips).unwrap();
    fs::write(clips.join("second.mkv"), b"two").unwrap();
    let playlist = root.path("list.m3u");
    fs::write(
        &playlist,
        "#EXTM3U\n#EXTINF:5,Second clip\nclips/second.mkv\nfirst.mp4\n",
    )
    .unwrap();

    let out = assert_success(&run(&[
        "input-media-list-import",
        text(&show),
        "9",
        text(&playlist),
    ]));
    assert!(out.contains("media-list-import:"), "{out}");
    assert_eq!(out.lines().last(), Some("input=9 items=3 added=2"));
    let loaded = load(&show);
    let list = loaded.project().media_list(input(9)).unwrap();
    assert_eq!(list.items.len(), 3);
    assert_eq!(list.items[1].id, 2);
    assert_eq!(list.items[1].title.as_deref(), Some("Second clip"));
    assert_eq!(list.items[2].title.as_deref(), Some("first"));
    assert_eq!(list.active, 1);
    for item in &list.items[1..] {
        let key = item.asset_uri.strip_prefix("asset://").unwrap();
        assert!(
            show.join("assets").join(key).is_file(),
            "{}",
            item.asset_uri
        );
    }

    // A missing entry refuses the whole import before anything is copied.
    let manifest = fs::read(show.join("project.json")).unwrap();
    fs::write(&playlist, "missing.mp4\n").unwrap();
    assert_failure_contains(
        &run(&["input-media-list-import", text(&show), "9", text(&playlist)]),
        "not a file",
    );
    assert_eq!(fs::read(show.join("project.json")).unwrap(), manifest);
}

#[test]
fn title_design_import_flattens_a_design_into_a_title_input() {
    let root = TempRoot::new();
    let show = root.path("design.freemix");
    new_project(&show, "Design");
    let design = root.path("score.fmdesign");
    let document = format!(
        r##"{{
  "contract": "freemix.title-design",
  "schema_version": {CURRENT_SCHEMA_VERSION},
  "id": 4,
  "name": "Score bug",
  "width": 640,
  "height": 360,
  "background": "#00000000",
  "fields": [{{"id": 1, "name": "Score", "default": {{"type": "number", "value": 5}}}}],
  "nodes": [],
  "roots": [],
  "children": [],
  "animation": {{"timebase": "30/1", "revision": 0, "in_frames": 0, "out_frames": 0, "tracks": []}}
}}"##
    );
    fs::write(&design, document).unwrap();
    let out = assert_success(&run(&[
        "title-design-import",
        text(&show),
        text(&design),
        "--id",
        "9",
        "--name",
        "Score bug",
    ]));
    assert!(
        out.starts_with(
            "title-design-import: template asset://titles/Score bug.fmtitle copied bytes="
        ),
        "{out}"
    );
    let loaded = load(&show);
    let (revision, fields) = title_fields(&loaded, 9);
    assert_eq!(revision, 0);
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].value, fm_model::TitleFieldValue::Number(5));
    assert_eq!(
        loaded
            .project()
            .inputs()
            .iter()
            .find(|candidate| candidate.id == input(9))
            .unwrap()
            .name,
        "Score bug"
    );
    let store = ProjectStore::new(&show).unwrap();
    let stored = store
        .load_title_template("asset://titles/Score bug.fmtitle")
        .unwrap();
    assert_eq!(stored.template.fields.len(), 1);
    assert!(stored.template.elements.is_empty());
    assert_eq!(store.validate_titles(&loaded), Vec::new());

    // A taken input id is refused before the design is imported.
    let manifest = fs::read(show.join("project.json")).unwrap();
    assert_failure_contains(
        &run(&[
            "title-design-import",
            text(&show),
            text(&design),
            "--id",
            "9",
            "--name",
            "Another",
        ]),
        "already exists",
    );
    assert_eq!(fs::read(show.join("project.json")).unwrap(), manifest);
}

#[test]
#[allow(clippy::too_many_lines)]
fn input_media_list_item_edits_title_and_marks() {
    let root = TempRoot::new();
    let show = root.path("item-edit.freemix");
    new_project(&show, "Item edit");
    assert_success(&run(&[
        "media-input-add",
        text(&show),
        "9",
        "Clip",
        "asset://clip.mkv",
    ]));
    let store = ProjectStore::new(&show).unwrap();
    let stored = store.load().unwrap();
    let mut project = stored.project().clone();
    project.set_media_lists(
        [(
            input(9),
            fm_model::MediaList::new(
                vec![
                    fm_model::MediaListItem::new(1, "asset://clip.mkv"),
                    fm_model::MediaListItem::new(2, "asset://clip2.mkv"),
                    fm_model::MediaListItem::new(3, "asset://clip3.mkv"),
                ],
                fm_model::MediaListOptions::default(),
            )
            .unwrap(),
        )]
        .into_iter()
        .collect(),
    );
    store.save(&stored.with_project(project).unwrap()).unwrap();

    assert_success(&run(&[
        "input-media-list-item",
        text(&show),
        "9",
        "title",
        "1",
        "Opening",
    ]));
    assert_success(&run(&[
        "input-media-list-item",
        text(&show),
        "9",
        "marks",
        "1",
        "10",
        "200",
    ]));
    let loaded = load(&show);
    let list = loaded.project().media_list(input(9)).unwrap();
    assert_eq!(list.items[0].title.as_deref(), Some("Opening"));
    assert_eq!(list.items[0].mark_in, 10);
    assert_eq!(list.items[0].mark_out, Some(200));

    // `-` clears the title and `end` clears the out mark.
    assert_success(&run(&[
        "input-media-list-item",
        text(&show),
        "9",
        "title",
        "1",
        "-",
    ]));
    assert_success(&run(&[
        "input-media-list-item",
        text(&show),
        "9",
        "marks",
        "1",
        "0",
        "end",
    ]));
    let loaded = load(&show);
    let list = loaded.project().media_list(input(9)).unwrap();
    assert_eq!(list.items[0].title, None);
    assert_eq!(list.items[0].mark_in, 0);
    assert_eq!(list.items[0].mark_out, None);

    // Reordering keeps the ids and the active item; the position clamps.
    assert_success(&run(&[
        "input-media-list-item",
        text(&show),
        "9",
        "move",
        "3",
        "1",
    ]));
    let loaded = load(&show);
    let list = loaded.project().media_list(input(9)).unwrap();
    assert_eq!(
        list.items.iter().map(|item| item.id).collect::<Vec<_>>(),
        vec![1, 3, 2]
    );
    assert_eq!(list.active, 1);

    // The list's own transition is editable.
    assert_success(&run(&[
        "input-media-list-transition",
        text(&show),
        "9",
        "fade",
        "30",
    ]));
    let loaded = load(&show);
    let list = loaded.project().media_list(input(9)).unwrap();
    assert_eq!(
        list.options.transition.kind,
        fm_model::MediaListTransitionKind::Fade
    );
    assert_eq!(list.options.transition.duration_frames, 30);

    // An out mark at or before the in mark is refused and leaves the list
    // unchanged (the rejected command's receipt still advances the project).
    let before = load(&show);
    let before_list = before.project().media_list(input(9)).unwrap().clone();
    assert!(
        !run(&[
            "input-media-list-item",
            text(&show),
            "9",
            "marks",
            "1",
            "200",
            "100",
        ])
        .status
        .success()
    );
    let after = load(&show);
    assert_eq!(after.project().media_list(input(9)), Some(&before_list));
}

#[test]
fn settings_import_apply_updates_format_and_restart_only() {
    let root = TempRoot::new();
    let show = root.path("apply-settings.freemix");
    new_project(&show, "Apply settings");
    assert_success(&run(&["audio-bus-add", text(&show), "1", "Program bus"]));
    let export = root.path("settings.json");
    assert_success(&run(&["settings-export", text(&show), text(&export)]));
    let json = fs::read_to_string(&export).unwrap();
    let changed = json
        .replace(
            "\"format.frame_rate.numerator\": {\"integer\": 60000}",
            "\"format.frame_rate.numerator\": {\"integer\": 30000}",
        )
        .replace(
            "\"format.video.width\": {\"integer\": 1920}",
            "\"format.video.width\": {\"integer\": 1280}",
        )
        .replace(
            "\"format.video.height\": {\"integer\": 1080}",
            "\"format.video.height\": {\"integer\": 720}",
        )
        .replace(
            "\"restart_policy.mode\": {\"text\": \"never\"}",
            "\"restart_policy.mode\": {\"text\": \"always\"}",
        );
    assert_ne!(changed, json);
    let changed_path = root.path("apply.json");
    fs::write(&changed_path, changed).unwrap();
    let out = assert_success(&run(&[
        "settings-import",
        text(&show),
        text(&changed_path),
        "--apply",
    ]));
    assert!(
        out.contains("settings-import: 0 added, 4 changed, 0 removed; applied"),
        "{out}"
    );
    let loaded = load(&show);
    let settings = loaded.project().settings();
    assert_eq!(
        settings.frame_rate,
        fm_types::FrameRate::new(30_000, 1_001).unwrap()
    );
    assert_eq!(
        settings.video.dimensions,
        fm_types::VideoDimensions::new(1_280, 720).unwrap()
    );
    assert_eq!(settings.video.frame_rate, settings.frame_rate);
    assert_eq!(
        loaded.project().restart_policy(),
        fm_model::RestartPolicy::Always
    );

    // Audio bus names are applied too.
    let first_export = root.path("settings-2.json");
    assert_success(&run(&["settings-export", text(&show), text(&first_export)]));
    let json = fs::read_to_string(&first_export).unwrap();
    let changed = json.replace(
        "\"audio_buses.1.name\": {\"text\": \"Program bus\"}",
        "\"audio_buses.1.name\": {\"text\": \"Clean feed\"}",
    );
    assert_ne!(changed, json);
    let changed_path = root.path("bus.json");
    fs::write(&changed_path, changed).unwrap();
    let out = assert_success(&run(&[
        "settings-import",
        text(&show),
        text(&changed_path),
        "--apply",
    ]));
    assert!(
        out.contains("0 added, 1 changed, 0 removed; applied"),
        "{out}"
    );
    let loaded = load(&show);
    assert_eq!(loaded.project().audio_buses()[0].name, "Clean feed");

    // A stream-target change is not applied yet, and refuses the whole
    // import before anything is saved.
    let second_export = root.path("settings-3.json");
    assert_success(&run(&[
        "settings-export",
        text(&show),
        text(&second_export),
    ]));
    let json = fs::read_to_string(&second_export).unwrap();
    let changed = json.replace(
        "\n  }\n}\n",
        ",\n    \"stream_targets.1.name\": {\"text\": \"Live\"},\n    \"stream_targets.1.protocol\": {\"text\": \"rtmp\"}\n  }\n}\n",
    );
    assert_ne!(changed, json);
    let changed_path = root.path("stream.json");
    fs::write(&changed_path, changed).unwrap();
    let refused = run(&[
        "settings-import",
        text(&show),
        text(&changed_path),
        "--apply",
    ]);
    assert_failure_contains(
        &refused,
        "adding a keyed stream target needs its stream key",
    );
    let loaded = load(&show);
    assert_eq!(loaded.project().audio_buses()[0].name, "Clean feed");
}
