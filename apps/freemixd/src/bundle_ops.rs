//! Remote host-side project bundle operations (RC-012, Protocol 2.190).
//!
//! Each operation works only on the explicit daemon-host paths it was given:
//! portable export, template instantiation, append, relink planning/apply, and
//! recent-projects document maintenance. Mutating operations open the target
//! bundle's journal exclusively through the persistence store, so a bundle a
//! running daemon already holds is refused with `project_locked` rather than
//! rewritten behind the daemon's back.

use std::{
    fs,
    num::NonZeroU128,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use fm_persistence::{
    BundleError, JournalError, MAX_RECENT_PROJECTS, ProjectStore, RecentProjectStatus,
    RecentProjects, RecentProjectsError, RelinkResolution, RelinkSearch, StoreError, StoredProject,
};
use fm_protocol::{
    MAX_PROJECT_BUNDLE_RECENT_ENTRIES, ProjectBundleOperation, ProjectBundleOutcome,
    ProjectBundleRecentEntry, ProjectBundleRecentState, ProjectBundleRequest,
};

static PROJECT_ID_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub(crate) struct BundleOpFailure {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
}

fn failure(code: &'static str, message: impl Into<String>) -> BundleOpFailure {
    BundleOpFailure {
        code,
        message: message.into(),
        retryable: false,
    }
}

fn bundle_failure(error: &BundleError) -> BundleOpFailure {
    let code = match &error {
        BundleError::Store(StoreError::Journal(JournalError::Locked { .. })) => "project_locked",
        BundleError::UnappliedJournal { .. } => "journal_unapplied",
        BundleError::DestinationExists(_) => "destination_exists",
        BundleError::DestinationInsideSource(_) => "destination_inside_source",
        BundleError::UnresolvedAssets(_) => "unresolved_assets",
        BundleError::TitleAssetRewriteUnsupported { .. } => "title_asset_rewrite",
        BundleError::StalePlan { .. } => "stale_plan",
        BundleError::Collision { .. } => "collision",
        BundleError::EmptyName => "invalid_name",
        BundleError::TemplateIdentityReused => "invalid_identity",
        BundleError::Cancelled => "cancelled",
        _ => "bundle_failed",
    };
    let message = if code == "project_locked" {
        "bundle is locked by a running daemon".to_owned()
    } else {
        error.to_string()
    };
    failure(code, message)
}

fn store_failure(error: &StoreError) -> BundleOpFailure {
    if matches!(&error, StoreError::Journal(JournalError::Locked { .. })) {
        failure("project_locked", "bundle is locked by a running daemon")
    } else {
        failure("bundle_failed", error.to_string())
    }
}

fn recent_failure(error: &RecentProjectsError) -> BundleOpFailure {
    match error {
        RecentProjectsError::Locked { .. } => failure(
            "recent_locked",
            "recent-projects file is locked by another process",
        ),
        RecentProjectsError::InvalidCapacity { .. } => {
            failure("invalid_request", error.to_string())
        }
        _ => failure("recent_failed", error.to_string()),
    }
}

fn load_mutable(store: &ProjectStore) -> Result<StoredProject, BundleOpFailure> {
    let stored = store.load().map_err(|error| store_failure(&error))?;
    if store
        .journal_path()
        .try_exists()
        .map_err(|error| failure("bundle_failed", error.to_string()))?
    {
        let scan = store
            .scan_journal()
            .map_err(|error| store_failure(&error))?;
        if !scan.batches().is_empty() {
            return Err(failure(
                "journal_unapplied",
                "bundle has unapplied journal batches; recover it before this operation",
            ));
        }
    }
    Ok(stored)
}

fn open_store(path: &str) -> Result<ProjectStore, BundleOpFailure> {
    ProjectStore::new(Path::new(path)).map_err(|error| store_failure(&error))
}

fn fresh_project_id() -> Result<fm_types::ProjectId, BundleOpFailure> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| failure("bundle_failed", error.to_string()))?
        .as_nanos();
    let sequence = u128::from(PROJECT_ID_SEQUENCE.fetch_add(1, Ordering::Relaxed));
    let process = u128::from(std::process::id());
    let value = timestamp ^ (sequence << 64) ^ (process << 96);
    let value = NonZeroU128::new(value | 1)
        .ok_or_else(|| failure("bundle_failed", "generated project id was zero"))?;
    Ok(fm_types::ProjectId::new(value))
}

fn now_unix_ms() -> Result<u64, BundleOpFailure> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| failure("bundle_failed", error.to_string()))?
        .as_millis();
    u64::try_from(millis).map_err(|_| failure("bundle_failed", "system time exceeds u64 millis"))
}

fn broad_count(values: &[impl Sized]) -> u32 {
    u32::try_from(values.len()).unwrap_or(u32::MAX)
}

fn recent_state(status: RecentProjectStatus) -> ProjectBundleRecentState {
    match status {
        RecentProjectStatus::Available => ProjectBundleRecentState::Available,
        RecentProjectStatus::Missing => ProjectBundleRecentState::Missing,
        RecentProjectStatus::NotABundle => ProjectBundleRecentState::NotABundle,
    }
}

fn recent_outcome(
    file: &str,
    capacity: u32,
    removed: Vec<String>,
) -> Result<ProjectBundleOutcome, BundleOpFailure> {
    let recent = RecentProjects::load(Path::new(file), MAX_RECENT_PROJECTS)
        .map_err(|error| recent_failure(&error))?;
    let total = u32::try_from(recent.entries().len()).unwrap_or(u32::MAX);
    let entries = recent
        .statuses()
        .into_iter()
        .take(MAX_PROJECT_BUNDLE_RECENT_ENTRIES)
        .map(|(entry, status)| ProjectBundleRecentEntry {
            path: entry.path.to_string_lossy().into_owned(),
            name: entry.name.clone(),
            opened_at_unix_ms: entry.opened_at_unix_ms,
            state: recent_state(status),
        })
        .collect::<Vec<_>>();
    let truncated = recent.entries().len() > entries.len();
    let removed_total = u32::try_from(removed.len()).unwrap_or(u32::MAX);
    let removed = removed
        .into_iter()
        .take(MAX_PROJECT_BUNDLE_RECENT_ENTRIES)
        .collect();
    Ok(ProjectBundleOutcome::Recent {
        capacity,
        total,
        truncated,
        entries,
        removed,
        removed_total,
    })
}

fn resolve_for_lock(path: &Path) -> PathBuf {
    if let Ok(resolved) = fs::canonicalize(path) {
        return resolved;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(resolved) = fs::canonicalize(parent)
    {
        return resolved.join(name);
    }
    path.to_path_buf()
}

fn refers_to_served_bundle(path: &str, served_root: &Path) -> bool {
    let served = resolve_for_lock(served_root);
    let resolved = resolve_for_lock(Path::new(path));
    resolved == served || resolved.starts_with(&served)
}

fn require_not_served(path: &str, served_root: &Path) -> Result<(), BundleOpFailure> {
    if refers_to_served_bundle(path, served_root) {
        Err(failure(
            "project_locked",
            "the served project bundle is live and cannot be used by a host bundle operation",
        ))
    } else {
        Ok(())
    }
}

/// Executes one admitted remote project bundle operation on the worker.
pub(crate) fn execute(
    request: &ProjectBundleRequest,
    served_root: &Path,
) -> Result<ProjectBundleOutcome, BundleOpFailure> {
    match &request.operation {
        ProjectBundleOperation::Export {
            source,
            destination,
        } => {
            require_not_served(source, served_root)?;
            require_not_served(destination, served_root)?;
            execute_operation(request)
        }
        ProjectBundleOperation::Template {
            template,
            destination,
            ..
        } => {
            require_not_served(template, served_root)?;
            require_not_served(destination, served_root)?;
            execute_operation(request)
        }
        ProjectBundleOperation::Append { target, source } => {
            require_not_served(target, served_root)?;
            require_not_served(source, served_root)?;
            execute_operation(request)
        }
        ProjectBundleOperation::Relink { path, .. } => {
            require_not_served(path, served_root)?;
            execute_operation(request)
        }
        ProjectBundleOperation::RecentList { file }
        | ProjectBundleOperation::RecentPrune { file } => {
            require_not_served(file, served_root)?;
            execute_operation(request)
        }
        ProjectBundleOperation::RecentAdd { file, project, .. }
        | ProjectBundleOperation::RecentRemove { file, project } => {
            require_not_served(file, served_root)?;
            require_not_served(project, served_root)?;
            execute_operation(request)
        }
    }
}

#[allow(clippy::too_many_lines)] // one branch per project bundle operation
fn execute_operation(
    request: &ProjectBundleRequest,
) -> Result<ProjectBundleOutcome, BundleOpFailure> {
    let max_recent_capacity = u32::try_from(MAX_RECENT_PROJECTS).unwrap_or(u32::MAX);
    match &request.operation {
        ProjectBundleOperation::Export {
            source,
            destination,
        } => {
            let source_store = open_store(source)?;
            let destination_store = open_store(destination)?;
            let export = source_store
                .export_portable_bundle(&destination_store)
                .map_err(|error| bundle_failure(&error))?;
            let bytes = export.assets.iter().map(|asset| asset.bytes).sum();
            Ok(ProjectBundleOutcome::Exported {
                project_id: export.project.project().id().to_string(),
                name: export.project.project().name().to_owned(),
                assets: u32::try_from(export.assets.len()).unwrap_or(u32::MAX),
                bytes,
            })
        }
        ProjectBundleOperation::Template {
            template,
            destination,
            name,
        } => {
            let template_store = open_store(template)?;
            let destination_store = open_store(destination)?;
            let project_id = fresh_project_id()?;
            let export = template_store
                .instantiate_template(&destination_store, project_id, name)
                .map_err(|error| bundle_failure(&error))?;
            let bytes = export.assets.iter().map(|asset| asset.bytes).sum();
            Ok(ProjectBundleOutcome::Exported {
                project_id: export.project.project().id().to_string(),
                name: export.project.project().name().to_owned(),
                assets: u32::try_from(export.assets.len()).unwrap_or(u32::MAX),
                bytes,
            })
        }
        ProjectBundleOperation::Append { target, source } => {
            let target_store = open_store(target)?;
            let target_project = load_mutable(&target_store)?;
            let source_store = open_store(source)?;
            let (appended, report) = target_store
                .append_project(&target_project, &source_store)
                .map_err(|error| bundle_failure(&error))?;
            target_store
                .save(&appended)
                .map_err(|error| store_failure(&error))?;
            let renamed = report.renamed_inputs.len()
                + report.renamed_scenes.len()
                + report.renamed_audio_buses.len()
                + report.renamed_outputs.len()
                + report.renamed_stream_targets.len()
                + report.renamed_input_categories.len()
                + report.renamed_animation_presets.len()
                + report.renamed_scripts.len()
                + report.renamed_production_clocks.len();
            let skipped = report.skipped.outputs
                + report.skipped.audio_buses
                + report.skipped.stream_targets
                + report.skipped.stingers
                + usize::from(report.skipped.main_mix)
                + usize::from(report.skipped.program_grade)
                + report.skipped.display_outputs
                + report.skipped.alert_rules
                + usize::from(report.skipped.transition_favorites)
                + usize::from(report.skipped.live_lan)
                + usize::from(report.skipped.replay_settings)
                + usize::from(report.skipped.playlist_loop)
                + report.skipped.shortcuts
                + report.skipped.ptz_presets;
            Ok(ProjectBundleOutcome::Appended {
                inputs: broad_count(&report.inputs),
                scenes: broad_count(&report.scenes),
                audio_buses: broad_count(&report.audio_buses),
                outputs: broad_count(&report.outputs),
                stream_targets: broad_count(&report.stream_targets),
                assets: broad_count(&report.assets),
                renamed: u32::try_from(renamed).unwrap_or(u32::MAX),
                skipped: u32::try_from(skipped).unwrap_or(u32::MAX),
            })
        }
        ProjectBundleOperation::Relink {
            path,
            search,
            apply,
        } => {
            let store = open_store(path)?;
            let stored = load_mutable(&store)?;
            let directories = search.iter().map(PathBuf::from).collect();
            let plan = store
                .plan_media_relink(&stored, &RelinkSearch::new(directories))
                .map_err(|error| bundle_failure(&error))?;
            let resolved = plan
                .entries
                .iter()
                .filter(|entry| {
                    matches!(
                        entry.resolution,
                        RelinkResolution::RewriteUri { .. }
                            | RelinkResolution::Import { .. }
                            | RelinkResolution::ImportFolder { .. }
                    )
                })
                .count();
            let unresolved_plan = plan.entries.len().saturating_sub(resolved);
            if *apply {
                let outcome = store
                    .apply_media_relink(&stored, &plan)
                    .map_err(|error| bundle_failure(&error))?;
                if !outcome.relinked.is_empty() {
                    store
                        .save(&outcome.project)
                        .map_err(|error| store_failure(&error))?;
                }
                Ok(ProjectBundleOutcome::Relinked {
                    resolved: u32::try_from(resolved).unwrap_or(u32::MAX),
                    unresolved: broad_count(&outcome.unresolved),
                    relinked: broad_count(&outcome.relinked),
                    imported_bytes: outcome.imported_bytes,
                    applied: true,
                })
            } else {
                Ok(ProjectBundleOutcome::Relinked {
                    resolved: u32::try_from(resolved).unwrap_or(u32::MAX),
                    unresolved: u32::try_from(unresolved_plan).unwrap_or(u32::MAX),
                    relinked: 0,
                    imported_bytes: 0,
                    applied: false,
                })
            }
        }
        ProjectBundleOperation::RecentList { file } => {
            recent_outcome(file, max_recent_capacity, Vec::new())
        }
        ProjectBundleOperation::RecentAdd {
            file,
            project,
            capacity,
        } => {
            let store = open_store(project)?;
            let stored = store.load().map_err(|error| store_failure(&error))?;
            let opened_at = now_unix_ms()?;
            let capacity_usize = *capacity as usize;
            RecentProjects::update(Path::new(file), capacity_usize, |recent| {
                recent.record(&store, stored.project().name(), opened_at)
            })
            .map_err(|error| recent_failure(&error))?;
            recent_outcome(file, *capacity, Vec::new())
        }
        ProjectBundleOperation::RecentRemove { file, project } => {
            let project_path = PathBuf::from(project);
            let removed = RecentProjects::update(Path::new(file), MAX_RECENT_PROJECTS, |recent| {
                let removed = recent.remove(&project_path);
                Ok(removed)
            })
            .map_err(|error| recent_failure(&error))?;
            if !removed {
                return Err(failure(
                    "not_found",
                    format!("{project} is not in the recent-projects list"),
                ));
            }
            recent_outcome(file, max_recent_capacity, vec![project.clone()])
        }
        ProjectBundleOperation::RecentPrune { file } => {
            let removed = RecentProjects::update(Path::new(file), MAX_RECENT_PROJECTS, |recent| {
                Ok(recent
                    .prune_unavailable()
                    .into_iter()
                    .map(|entry| entry.path.to_string_lossy().into_owned())
                    .collect())
            })
            .map_err(|error| recent_failure(&error))?;
            recent_outcome(file, max_recent_capacity, removed)
        }
    }
}
