//! Controlled live project switch markers (RC-012, Protocol 2.191).
//!
//! A switch is staged beside the served bundle as `.project-switch`; the
//! accepting daemon writes the marker before answering, then shuts down
//! cleanly. The next start follows the marker once: `open` moves to the target
//! bundle and consumes the pointer, `restore` applies the newest usable
//! autosave with the journal already closed, and `reload` merely consumes the
//! marker and reopens the durable manifest. A clean shutdown applies a
//! `restore` marker in place after the journal closes and clears a `reload`
//! marker; an `open` marker remains until the next start consumes it, and a
//! planned target whose stale open pointers lead back to the served bundle has
//! those pointers cleared when switching back.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use fm_persistence::{ProjectPosition, ProjectStore};
use fm_protocol::ServerIdentity;
use fm_types::ProjectId;

use crate::{AppFailure, AppResult};

const MARKER: &str = ".project-switch";
const MARKER_VERSION: &str = "v=1";
/// Most fresh staging names tried before giving up.
const MAX_STAGING_ATTEMPTS: u32 = 64;
static STAGING_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SwitchPlan {
    Reload,
    Restore,
    Open { target: PathBuf },
}

/// What existing switch pointers on an `open` target mean for the served
/// bundle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum TargetPointer {
    /// The target bundle has no pending switch marker.
    Clear,
    /// The target's open pointers form a chain back to the served bundle;
    /// these are stale pointers from earlier switches and can be cleared.
    RedirectsToServed(Vec<PathBuf>),
    /// The target has a non-open marker, points elsewhere, or loops.
    Conflict,
}

/// One bundle's published restart pointer has this identity at the next
/// clean start (`control_server_identity` for the restored engine).
pub(crate) fn target_identity(project_id: ProjectId, position: ProjectPosition) -> ServerIdentity {
    let engine_id = format!("project-{project_id}");
    ServerIdentity {
        engine_id: engine_id.clone(),
        project_id: project_id.to_string(),
        state_epoch: position.state_epoch,
        log_id: format!("{engine_id}-log"),
    }
}

fn marker_path(root: &Path) -> PathBuf {
    root.join(MARKER)
}

/// A staging file uniquely owned by this call; dropping it removes the file
/// if it was not renamed into place. A leftover from an interrupted process is
/// never reused or deleted by a later call.
struct StagedMarker {
    path: PathBuf,
}

impl StagedMarker {
    fn remove(&self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Drop for StagedMarker {
    fn drop(&mut self) {
        self.remove();
    }
}

fn already_pending_error() -> Box<dyn std::error::Error> {
    AppFailure("a project switch is already pending in this bundle".into()).into()
}

/// Exclusively creates a fresh temporary sibling for the marker. Leftover
/// staging files from an earlier process with the same id are skipped, never
/// overwritten.
fn create_staging_marker(root: &Path) -> io::Result<(StagedMarker, File)> {
    for _ in 0..MAX_STAGING_ATTEMPTS {
        let sequence = STAGING_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(
            ".project-switch-tmp-{}-{sequence}",
            std::process::id()
        ));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((StagedMarker { path }, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("no free switch marker staging file name"))
}

/// Stages a switch marker atomically. The marker bytes are synced to the
/// staging file before publication, and publication never replaces a marker
/// created concurrently, so two overlapping switches cannot race for the next
/// restart.
pub(crate) fn write_marker(root: &Path, plan: &SwitchPlan) -> AppResult<()> {
    let path = marker_path(root);
    if path.try_exists()? {
        return Err(already_pending_error());
    }
    let mut body = format!("{MARKER_VERSION}\n");
    match plan {
        SwitchPlan::Reload => body.push_str("operation=reload\n"),
        SwitchPlan::Restore => body.push_str("operation=restore\n"),
        SwitchPlan::Open { target } => {
            let target = target
                .to_str()
                .ok_or_else(|| AppFailure("switch target path is not UTF-8".into()))?;
            body.push_str("operation=open\ntarget=");
            body.push_str(target);
            body.push('\n');
        }
    }
    let (staged, mut file) = create_staging_marker(root)?;
    let write_result = file
        .write_all(body.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    write_result?;
    // Publish without clobbering: a hard link fails atomically when the
    // marker already exists. Filesystems without hard links fall back to a
    // checked rename.
    match fs::hard_link(&staged.path, &path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(already_pending_error());
        }
        Err(_) => {
            if path.try_exists()? {
                return Err(already_pending_error());
            }
            fs::rename(&staged.path, &path)?;
        }
    }
    staged.remove();
    if let Err(error) = sync_root(root) {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(())
}

/// Removes a staged switch marker. Missing markers are already consumed.
pub(crate) fn remove_marker(root: &Path) -> AppResult<()> {
    match fs::remove_file(marker_path(root)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    sync_root(root)
}

fn same_path(left: &Path, right: &Path) -> bool {
    let resolve = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    resolve(left) == resolve(right)
}

/// Inspects an `open` target for a pending switch marker. A chain of open
/// pointers back to the served bundle is a stale switch-back trail: the
/// target last directed a daemon to the bundle now being served, so the
/// pointers can be cleared as part of the new switch. Any other marker is a
/// conflict.
pub(crate) fn inspect_target_pointer(
    target_root: &Path,
    served_root: &Path,
) -> AppResult<TargetPointer> {
    let mut current = target_root.to_path_buf();
    let mut chain = Vec::new();
    for _ in 0..8 {
        match read_marker(&current)? {
            None => {
                return Ok(if chain.is_empty() {
                    TargetPointer::Clear
                } else {
                    TargetPointer::Conflict
                });
            }
            Some(SwitchPlan::Open { target }) => {
                chain.push(current.clone());
                if same_path(&target, served_root) {
                    return Ok(TargetPointer::RedirectsToServed(chain));
                }
                current = target;
            }
            Some(SwitchPlan::Reload | SwitchPlan::Restore) => {
                return Ok(TargetPointer::Conflict);
            }
        }
    }
    Ok(TargetPointer::Conflict)
}

#[cfg(unix)]
fn sync_root(root: &Path) -> AppResult<()> {
    fs::File::open(root)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_root(_root: &Path) -> AppResult<()> {
    Ok(())
}

/// Reads a marker without consuming it.
pub(crate) fn read_marker(root: &Path) -> AppResult<Option<SwitchPlan>> {
    let path = marker_path(root);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut lines = text.lines();
    if lines.next() != Some(MARKER_VERSION) {
        return Err(AppFailure("project switch marker has an invalid version".into()).into());
    }
    let operation = lines
        .next()
        .and_then(|line| line.strip_prefix("operation="))
        .ok_or_else(|| AppFailure("project switch marker has no operation".into()))?;
    let plan = match operation {
        "reload" => {
            if lines.next().is_some() {
                return Err(AppFailure("reload switch marker has unexpected fields".into()).into());
            }
            SwitchPlan::Reload
        }
        "restore" => {
            if lines.next().is_some() {
                return Err(
                    AppFailure("restore switch marker has unexpected fields".into()).into(),
                );
            }
            SwitchPlan::Restore
        }
        "open" => {
            let target = lines
                .next()
                .and_then(|line| line.strip_prefix("target="))
                .ok_or_else(|| AppFailure("open switch marker has no target".into()))?;
            if lines.next().is_some() {
                return Err(AppFailure("open switch marker has unexpected fields".into()).into());
            }
            let target_path = Path::new(target);
            if target.is_empty()
                || target.len() > fm_protocol::MAX_PROJECT_BUNDLE_PATH_BYTES
                || target.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
                || !target_path.is_absolute()
                || target_path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                return Err(AppFailure("open switch marker target is invalid".into()).into());
            }
            SwitchPlan::Open {
                target: PathBuf::from(target),
            }
        }
        _ => return Err(AppFailure("project switch marker operation is invalid".into()).into()),
    };
    Ok(Some(plan))
}

/// Applies a restore marker now that no journal writer holds the bundle:
/// replaces the durable manifest with the newest usable autosave and removes
/// the prior journal so its later batches cannot shadow the restored state.
pub(crate) fn restore_in_place(store: &ProjectStore) -> AppResult<()> {
    let recovery = store
        .recover_autosave()
        .map_err(|error| AppFailure(format!("live restore failed: {error}")))?;
    let Some((_generation, snapshot)) = recovery.recovered else {
        return Err(AppFailure("live restore found no usable autosave generation".into()).into());
    };
    store
        .save(&snapshot)
        .map_err(|error| AppFailure(format!("live restore save failed: {error}")))?;
    let journal_path = store.journal_path();
    if journal_path.try_exists()? {
        if journal_path.is_dir() {
            fs::remove_dir_all(&journal_path)?;
        } else {
            fs::remove_file(&journal_path)?;
        }
    }
    sync_root(store.root())?;
    eprintln!(
        "FREEMIXD_SWITCH\tv=1\tapply=restore\tproject_id={}\trevision={}",
        snapshot.project().id(),
        snapshot.position().revision
    );
    Ok(())
}

/// Applies a staged restore and always consumes its marker, even when the
/// restore fails, so a failed start cannot repeat the same failure forever.
fn apply_restore_marker(store: &ProjectStore) -> AppResult<()> {
    let applied = restore_in_place(store);
    let cleared = remove_marker(store.root());
    match (applied, cleared) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), _) | (Ok(()), Err(error)) => Err(error),
    }
}

/// Resolves the served path at startup, consuming reload/restore markers and
/// following open markers once (bounded to guard against cycles). Each open
/// pointer is removed as it is followed so switching back cannot form a loop,
/// and an unusable marker is cleared after one failed start instead of
/// poisoning every later restart.
pub(crate) fn resolve_startup_path(path: &Path) -> AppResult<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..8 {
        let plan = match read_marker(&current) {
            Ok(plan) => plan,
            Err(error) => {
                let _ = remove_marker(&current);
                return Err(error);
            }
        };
        let Some(plan) = plan else {
            return Ok(current);
        };
        match plan {
            SwitchPlan::Reload => {
                remove_marker(&current)?;
                return Ok(current);
            }
            SwitchPlan::Restore => {
                let store = ProjectStore::new(&current)?;
                apply_restore_marker(&store)?;
                return Ok(current);
            }
            SwitchPlan::Open { target } => {
                remove_marker(&current)?;
                current = target;
            }
        }
    }
    let _ = remove_marker(&current);
    Err(AppFailure("project switch marker chain is cyclic or too deep".into()).into())
}

/// Finishes a clean shutdown of an accepted switch: a restore is applied
/// here (the journal has been dropped), a reload marker is consumed, and an
/// open marker remains until the next start follows and consumes it.
pub(crate) fn finish_shutdown(store: &ProjectStore) -> AppResult<()> {
    match read_marker(store.root())? {
        None | Some(SwitchPlan::Open { .. }) => Ok(()),
        Some(SwitchPlan::Reload) => remove_marker(store.root()),
        Some(SwitchPlan::Restore) => apply_restore_marker(store),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target_of_length(length: usize) -> String {
        let mut target = std::env::temp_dir().to_string_lossy().into_owned();
        if !target.ends_with(std::path::MAIN_SEPARATOR) {
            target.push(std::path::MAIN_SEPARATOR);
        }
        assert!(
            target.len() < length,
            "temporary directory path is too long for a {length}-byte target"
        );
        target.push_str(&"a".repeat(length - target.len()));
        assert_eq!(target.len(), length);
        target
    }

    fn open_marker(root: &Path, target: &Path) {
        fs::create_dir_all(root).unwrap();
        fs::write(
            marker_path(root),
            format!("v=1\noperation=open\ntarget={}\n", target.to_string_lossy()),
        )
        .unwrap();
    }

    fn name_entries(root: &Path) -> Vec<String> {
        let mut names = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn read_marker_parses_valid_plans_and_accepts_the_maximum_target_length() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("plans.freemix");
        assert_eq!(read_marker(&root).unwrap(), None);

        let boundary_target = target_of_length(fm_protocol::MAX_PROJECT_BUNDLE_PATH_BYTES);
        let open = format!("v=1\noperation=open\ntarget={boundary_target}\n");
        fs::create_dir_all(&root).unwrap();
        for (body, expected) in [
            ("v=1\noperation=reload\n".to_owned(), SwitchPlan::Reload),
            ("v=1\noperation=restore\n".to_owned(), SwitchPlan::Restore),
            (
                open,
                SwitchPlan::Open {
                    target: PathBuf::from(&boundary_target),
                },
            ),
        ] {
            fs::write(marker_path(&root), body).unwrap();
            assert_eq!(read_marker(&root).unwrap(), Some(expected));
            assert!(marker_path(&root).exists(), "read_marker must not consume");
        }
    }

    #[test]
    fn read_marker_rejects_malformed_markers_and_unsafe_targets() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("invalid.freemix");
        fs::create_dir_all(&root).unwrap();
        let traversal_target = std::env::temp_dir().join("..").join("escape.freemix");
        let long_target = target_of_length(fm_protocol::MAX_PROJECT_BUNDLE_PATH_BYTES + 1);
        let extra_open = format!(
            "v=1\noperation=open\ntarget={}\nextra=1\n",
            std::env::temp_dir().join("extra.freemix").to_string_lossy()
        );
        let cases = [
            ("empty", String::new(), "marker has an invalid version"),
            (
                "wrong version",
                "v=2\noperation=reload\n".to_owned(),
                "marker has an invalid version",
            ),
            (
                "missing operation",
                "v=1\n".to_owned(),
                "marker has no operation",
            ),
            (
                "unknown operation",
                "v=1\noperation=swap\n".to_owned(),
                "operation is invalid",
            ),
            (
                "reload extra field",
                "v=1\noperation=reload\nextra=1\n".to_owned(),
                "reload switch marker has unexpected fields",
            ),
            (
                "restore extra field",
                "v=1\noperation=restore\ntarget=/tmp/x\n".to_owned(),
                "restore switch marker has unexpected fields",
            ),
            (
                "open missing target",
                "v=1\noperation=open\n".to_owned(),
                "open switch marker has no target",
            ),
            (
                "open empty target",
                "v=1\noperation=open\ntarget=\n".to_owned(),
                "open switch marker target is invalid",
            ),
            (
                "open relative target",
                "v=1\noperation=open\ntarget=relative.freemix\n".to_owned(),
                "open switch marker target is invalid",
            ),
            (
                "open traversal target",
                format!(
                    "v=1\noperation=open\ntarget={}\n",
                    traversal_target.to_string_lossy()
                ),
                "open switch marker target is invalid",
            ),
            (
                "open overlong target",
                format!("v=1\noperation=open\ntarget={long_target}\n"),
                "open switch marker target is invalid",
            ),
            (
                "open control character target",
                "v=1\noperation=open\ntarget=/tmp/bad\tpath\n".to_owned(),
                "open switch marker target is invalid",
            ),
            (
                "open extra field",
                extra_open,
                "open switch marker has unexpected fields",
            ),
        ];
        for (label, body, needle) in cases {
            fs::write(marker_path(&root), body).unwrap();
            let error = read_marker(&root).unwrap_err().to_string();
            assert!(error.contains(needle), "{label}: {error}");
        }

        fs::write(marker_path(&root), b"\xff\xfe\n").unwrap();
        assert!(read_marker(&root).is_err(), "non-UTF-8 marker must fail");
        assert!(
            marker_path(&root).exists(),
            "read_marker must not consume a rejected marker"
        );
    }

    #[test]
    fn write_marker_refuses_a_pending_marker_without_overwriting_or_staging() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("pending.freemix");
        fs::create_dir_all(&root).unwrap();
        let original = b"v=1\noperation=restore\n";
        fs::write(marker_path(&root), original).unwrap();

        let error = write_marker(&root, &SwitchPlan::Reload)
            .unwrap_err()
            .to_string();
        assert!(error.contains("already pending"), "{error}");
        assert_eq!(fs::read(marker_path(&root)).unwrap(), original);
        assert_eq!(name_entries(&root), vec![MARKER.to_owned()]);
    }

    #[test]
    fn write_marker_publishes_exact_bytes_and_removes_its_staging_sibling() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("writes.freemix");
        fs::create_dir_all(&root).unwrap();
        let target = std::env::temp_dir().join("open-target.freemix");
        write_marker(
            &root,
            &SwitchPlan::Open {
                target: target.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(marker_path(&root)).unwrap(),
            format!("v=1\noperation=open\ntarget={}\n", target.to_string_lossy())
        );
        assert_eq!(name_entries(&root), vec![MARKER.to_owned()]);
        remove_marker(&root).unwrap();
        assert_eq!(read_marker(&root).unwrap(), None);
        assert!(name_entries(&root).is_empty());

        for (plan, expected) in [
            (SwitchPlan::Reload, "v=1\noperation=reload\n".to_owned()),
            (SwitchPlan::Restore, "v=1\noperation=restore\n".to_owned()),
        ] {
            write_marker(&root, &plan).unwrap();
            assert_eq!(fs::read_to_string(marker_path(&root)).unwrap(), expected);
            assert_eq!(name_entries(&root), vec![MARKER.to_owned()]);
            remove_marker(&root).unwrap();
        }
    }

    #[test]
    fn staging_is_exclusive_and_drop_removes_only_its_own_file() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("staging.freemix");
        fs::create_dir_all(&root).unwrap();
        let (first, mut first_file) = create_staging_marker(&root).unwrap();
        let (second, mut second_file) = create_staging_marker(&root).unwrap();
        let first_path = first.path.clone();
        let second_path = second.path.clone();
        assert_ne!(first_path, second_path);
        assert!(first_path.starts_with(&root));
        assert_eq!(name_entries(&root).len(), 2);

        first_file.write_all(b"first").unwrap();
        first_file.sync_all().unwrap();
        second_file.write_all(b"second").unwrap();
        second_file.sync_all().unwrap();
        drop(first_file);
        drop(second_file);

        drop(second);
        assert!(!second_path.exists());
        assert_eq!(fs::read(&first_path).unwrap(), b"first");
        assert_eq!(name_entries(&root).len(), 1);

        drop(first);
        assert!(name_entries(&root).is_empty());
    }

    #[test]
    fn inspect_target_pointer_finds_redirect_chains_back_to_served() {
        let directory = tempfile::tempdir().unwrap();
        let served = directory.path().join("served.freemix");
        let target = directory.path().join("target.freemix");
        let middle = directory.path().join("middle.freemix");
        for root in [&served, &target, &middle] {
            fs::create_dir_all(root).unwrap();
        }

        assert_eq!(
            inspect_target_pointer(&target, &served).unwrap(),
            TargetPointer::Clear
        );
        open_marker(&target, &served);
        assert_eq!(
            inspect_target_pointer(&target, &served).unwrap(),
            TargetPointer::RedirectsToServed(vec![target.clone()])
        );
        fs::remove_file(marker_path(&target)).unwrap();

        open_marker(&target, &middle);
        open_marker(&middle, &served);
        assert_eq!(
            inspect_target_pointer(&target, &served).unwrap(),
            TargetPointer::RedirectsToServed(vec![target.clone(), middle.clone()])
        );
    }

    #[test]
    fn inspect_target_pointer_conflicts_on_non_open_elsewhere_and_cycles() {
        let directory = tempfile::tempdir().unwrap();
        let served = directory.path().join("served.freemix");
        let target = directory.path().join("target.freemix");
        let middle = directory.path().join("middle.freemix");
        let elsewhere = directory.path().join("elsewhere.freemix");
        for root in [&served, &target, &middle, &elsewhere] {
            fs::create_dir_all(root).unwrap();
        }

        for marker in [
            b"v=1\noperation=reload\n".as_slice(),
            b"v=1\noperation=restore\n".as_slice(),
        ] {
            fs::write(marker_path(&target), marker).unwrap();
            assert_eq!(
                inspect_target_pointer(&target, &served).unwrap(),
                TargetPointer::Conflict
            );
        }
        open_marker(&target, &elsewhere);
        assert_eq!(
            inspect_target_pointer(&target, &served).unwrap(),
            TargetPointer::Conflict
        );
        open_marker(&target, &middle);
        fs::write(marker_path(&middle), b"v=1\noperation=reload\n").unwrap();
        assert_eq!(
            inspect_target_pointer(&target, &served).unwrap(),
            TargetPointer::Conflict
        );
        open_marker(&middle, &target);
        assert_eq!(
            inspect_target_pointer(&target, &served).unwrap(),
            TargetPointer::Conflict
        );
        fs::write(
            marker_path(&target),
            b"v=1\noperation=open\ntarget=relative\n",
        )
        .unwrap();
        assert!(inspect_target_pointer(&target, &served).is_err());
    }
}
