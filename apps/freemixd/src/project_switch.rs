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
    fs,
    path::{Path, PathBuf},
};

use fm_persistence::{ProjectPosition, ProjectStore};
use fm_protocol::ServerIdentity;
use fm_types::ProjectId;

use crate::{AppFailure, AppResult};

const MARKER: &str = ".project-switch";
const MARKER_VERSION: &str = "v=1";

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

/// Stages a switch marker atomically. An existing marker is refused so two
/// overlapping switches cannot race for the next restart.
pub(crate) fn write_marker(root: &Path, plan: &SwitchPlan) -> AppResult<()> {
    let path = marker_path(root);
    if path.try_exists()? {
        return Err(AppFailure("a project switch is already pending in this bundle".into()).into());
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
    let temp = root.join(format!(".project-switch-tmp-{}", std::process::id()));
    if let Err(error) = fs::write(&temp, body) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    if let Err(error) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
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

/// Resolves the served path at startup, consuming reload/restore markers and
/// following open markers once (bounded to guard against cycles). Each open
/// pointer is removed as it is followed so switching back cannot form a loop.
pub(crate) fn resolve_startup_path(path: &Path) -> AppResult<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..8 {
        let Some(plan) = read_marker(&current)? else {
            return Ok(current);
        };
        match plan {
            SwitchPlan::Reload => {
                remove_marker(&current)?;
                return Ok(current);
            }
            SwitchPlan::Restore => {
                let store = ProjectStore::new(&current)?;
                restore_in_place(&store)?;
                remove_marker(&current)?;
                return Ok(current);
            }
            SwitchPlan::Open { target } => {
                remove_marker(&current)?;
                current = target;
            }
        }
    }
    Err(AppFailure("project switch marker chain is cyclic or too deep".into()).into())
}

/// Finishes a clean shutdown of an accepted switch: a restore is applied
/// here (the journal has been dropped), a reload marker is consumed, and an
/// open marker remains until the next start follows and consumes it.
pub(crate) fn finish_shutdown(store: &ProjectStore) -> AppResult<()> {
    match read_marker(store.root())? {
        None | Some(SwitchPlan::Open { .. }) => Ok(()),
        Some(SwitchPlan::Reload) => remove_marker(store.root()),
        Some(SwitchPlan::Restore) => {
            restore_in_place(store)?;
            remove_marker(store.root())
        }
    }
}
