//! Project-domain operations run by the daemon's session scheduler.
//!
//! Peer queues, session admission, fairness, and loop ordering stay in
//! `sessions.rs`; this module owns project recovery/status/switch staging and
//! the bounded asynchronous project bundle operation channel. The borrowed
//! daemon context supplies authority, control, store, and bundle root without
//! copying that state here.

use std::{
    cell::{Cell, RefCell},
    path::Path,
    sync::mpsc,
};

use fm_daemon_journal::DurableStore;
use fm_persistence::StoredProject;
use fm_protocol::{ErrorMessage, ServerIdentity, StructuredError, WireMessage};

use crate::{SharedControl, recovery::StartupRecovery, sessions::MAX_BUNDLE_OPS_IN_FLIGHT};

pub(super) struct ProjectRecoveryFailure {
    pub(super) code: &'static str,
    pub(super) message: String,
    pub(super) retryable: bool,
}

/// Borrowed daemon state project operations read and stage against.
pub(super) struct ProjectContext<'a> {
    pub(super) authority: &'a ServerIdentity,
    pub(super) control: &'a SharedControl,
    pub(super) store: &'a dyn DurableStore,
    pub(super) bundle_root: &'a Path,
    pub(super) autosave_interval_seconds: u32,
    pub(super) startup_recovery: Option<StartupRecovery>,
}

/// Project recovery, switch staging, and the bounded project bundle operation
/// channel. Only this type increments or decrements the in-flight count and
/// drains completed bundle replies.
pub(super) struct ProjectOperations {
    /// Sends asynchronous project bundle operation answers back to the loop.
    reply_sender: mpsc::Sender<(u64, WireMessage)>,
    /// Answers from completed project bundle operations, keyed by peer id.
    replies: RefCell<mpsc::Receiver<(u64, WireMessage)>>,
    /// Project bundle operations still running.
    in_flight: Cell<usize>,
}

impl ProjectOperations {
    pub(super) fn new() -> Self {
        let (reply_sender, replies) = mpsc::channel();
        Self {
            reply_sender,
            replies: RefCell::new(replies),
            in_flight: Cell::new(0),
        }
    }

    /// The served project's autosave and startup-recovery status (RC-012,
    /// Protocol 2.188), sent at the end of each non-Web connection's initial
    /// sync.
    pub(super) fn project_recovery_status(
        &self,
        context: &ProjectContext<'_>,
    ) -> fm_protocol::ProjectRecoveryStatusMessage {
        self.project_recovery_status_result(context)
            .unwrap_or_else(|_| {
                self.recovery_status_with(
                    context,
                    fm_daemon_journal::AutosaveStoreStatus::default(),
                )
            })
    }

    /// The status with its autosave store read propagated, for an explicit
    /// status request (RC-012, Protocol 2.189).
    fn project_recovery_status_result(
        &self,
        context: &ProjectContext<'_>,
    ) -> crate::AppResult<fm_protocol::ProjectRecoveryStatusMessage> {
        let status = context.store.autosave_status()?.unwrap_or_default();
        Ok(self.recovery_status_with(context, status))
    }

    #[allow(clippy::unused_self)]
    fn recovery_status_with(
        &self,
        context: &ProjectContext<'_>,
        status: fm_daemon_journal::AutosaveStoreStatus,
    ) -> fm_protocol::ProjectRecoveryStatusMessage {
        fm_protocol::ProjectRecoveryStatusMessage {
            server: context.authority.clone(),
            autosave_interval_seconds: context.autosave_interval_seconds,
            autosave_generations: status.generations,
            latest_autosave_generation: status.latest_generation,
            startup_recovered_generation: context
                .startup_recovery
                .map(|recovery| recovery.generation),
            startup_recovered_revision: context.startup_recovery.map(|recovery| recovery.revision),
            startup_rejected_generations: context
                .startup_recovery
                .map_or(0, |recovery| recovery.rejected),
        }
    }

    /// Executes one admitted on-demand project recovery operation (RC-012,
    /// Protocol 2.189). An autosave or save captures an idle engine snapshot
    /// just as the timer and shutdown checkpoint do; work in flight refuses
    /// with a retryable `project_busy` instead of saving a torn position.
    pub(super) fn project_recovery_response(
        &self,
        context: &ProjectContext<'_>,
        request: &fm_protocol::ProjectRecoveryRequest,
        durable: &mut StoredProject,
    ) -> Result<fm_protocol::ProjectRecoveryResponse, ProjectRecoveryFailure> {
        let snapshot = match request.operation {
            fm_protocol::ProjectRecoveryOperation::Status => None,
            fm_protocol::ProjectRecoveryOperation::Autosave
            | fm_protocol::ProjectRecoveryOperation::Save => {
                match context.control.borrow().idle_engine_snapshot() {
                    Ok(snapshot) => Some(snapshot),
                    Err(fm_engine::SnapshotError::WorkInFlight) => {
                        return Err(ProjectRecoveryFailure {
                            code: "project_busy",
                            message: "project work is in flight; retry the recovery operation"
                                .into(),
                            retryable: true,
                        });
                    }
                    Err(error) => {
                        return Err(ProjectRecoveryFailure {
                            code: "project_unavailable",
                            message: error.to_string(),
                            retryable: false,
                        });
                    }
                }
            }
        };
        let mut written_generation = None;
        let mut saved_revision = None;
        match request.operation {
            fm_protocol::ProjectRecoveryOperation::Status => {}
            fm_protocol::ProjectRecoveryOperation::Autosave => {
                let snapshot = snapshot.ok_or_else(|| ProjectRecoveryFailure {
                    code: "project_unavailable",
                    message: "no idle snapshot was captured".into(),
                    retryable: false,
                })?;
                let project = crate::command_window::stored_project_checkpoint(durable, &snapshot)
                    .map_err(|error| ProjectRecoveryFailure {
                        code: "autosave_failed",
                        message: error.to_string(),
                        retryable: false,
                    })?;
                written_generation = context
                    .store
                    .write_autosave_now(&project, crate::autosave::AUTOSAVE_RETAINED_GENERATIONS)
                    .map_err(|error| ProjectRecoveryFailure {
                        code: "autosave_failed",
                        message: error.to_string(),
                        retryable: false,
                    })?;
            }
            fm_protocol::ProjectRecoveryOperation::Save => {
                let snapshot = snapshot.ok_or_else(|| ProjectRecoveryFailure {
                    code: "project_unavailable",
                    message: "no idle snapshot was captured".into(),
                    retryable: false,
                })?;
                let project = crate::command_window::stored_project_checkpoint(durable, &snapshot)
                    .map_err(|error| ProjectRecoveryFailure {
                        code: "save_failed",
                        message: error.to_string(),
                        retryable: false,
                    })?;
                context
                    .store
                    .checkpoint(&project)
                    .map_err(|error| ProjectRecoveryFailure {
                        code: "save_failed",
                        message: error.to_string(),
                        retryable: false,
                    })?;
                saved_revision = Some(project.position().revision);
                *durable = project;
            }
        }
        let status = self
            .project_recovery_status_result(context)
            .map_err(|error| ProjectRecoveryFailure {
                code: "recovery_unavailable",
                message: error.to_string(),
                retryable: false,
            })?;
        Ok(fm_protocol::ProjectRecoveryResponse {
            protocol: request.protocol,
            request_id: request.request_id.clone(),
            status,
            written_generation,
            saved_revision,
        })
    }

    /// Stages one controlled project switch (RC-012, Protocol 2.191) after
    /// checking every safety gate: an idle engine, no background persistence
    /// work, no desired recording or running stream destination, a valid
    /// target bundle without unapplied journal batches, and a fresh switch
    /// marker slot. Returns the identity the restarted daemon will publish.
    #[allow(clippy::unused_self, clippy::too_many_lines)] // one validation per switch mode and safety gate
    pub(super) fn project_switch_response(
        &self,
        context: &ProjectContext<'_>,
        request: &fm_protocol::ProjectSwitchRequest,
        durable: &StoredProject,
    ) -> Result<fm_protocol::ProjectSwitchResponse, ProjectRecoveryFailure> {
        let failure =
            |code: &'static str, message: String, retryable: bool| ProjectRecoveryFailure {
                code,
                message,
                retryable,
            };
        if context.store.busy() {
            return Err(failure(
                "project_busy",
                "background persistence work is still running; retry the switch".into(),
                true,
            ));
        }
        match context.control.borrow().idle_engine_snapshot() {
            Ok(_) => {}
            Err(fm_engine::SnapshotError::WorkInFlight) => {
                return Err(failure(
                    "project_busy",
                    "project work is in flight; retry the switch".into(),
                    true,
                ));
            }
            Err(error) => {
                return Err(failure("project_unavailable", error.to_string(), false));
            }
        }
        let project = durable.project();
        let recording = project
            .recording_desired_slots()
            .iter()
            .any(|&active| active);
        let streaming = project
            .stream_targets()
            .iter()
            .any(fm_model::StreamTarget::running);
        if recording || streaming {
            return Err(failure(
                "project_active",
                "stop recordings and stream destinations before switching projects".into(),
                false,
            ));
        }
        let root_text = |root: &std::path::Path| -> Result<String, ProjectRecoveryFailure> {
            let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            canonical.to_str().map(str::to_owned).ok_or_else(|| {
                failure(
                    "switch_path_invalid",
                    "bundle path is not UTF-8".into(),
                    false,
                )
            })
        };
        let served_root = root_text(context.bundle_root)?;
        let served_path = std::path::Path::new(&served_root);
        let (target_bundle, target_position, target_id, plan, clear_target_markers) = match &request
            .operation
        {
            fm_protocol::ProjectSwitchOperation::Reload => {
                let store = fm_persistence::ProjectStore::new(context.bundle_root)
                    .map_err(|error| failure("bundle_invalid", error.to_string(), false))?;
                let manifest = store
                    .load()
                    .map_err(|error| failure("bundle_invalid", error.to_string(), false))?;
                if manifest.project().id() != durable.project().id() {
                    return Err(failure(
                        "identity_mismatch",
                        "durable manifest names a different project".into(),
                        false,
                    ));
                }
                if manifest.position().revision != durable.position().revision {
                    return Err(failure(
                        "unapplied_state",
                        "journal has edits newer than the durable manifest; save first or restart offline".into(),
                        false,
                    ));
                }
                (
                    served_root.clone(),
                    manifest.position(),
                    manifest.project().id(),
                    crate::project_switch::SwitchPlan::Reload,
                    Vec::new(),
                )
            }
            fm_protocol::ProjectSwitchOperation::Restore => {
                let store = fm_persistence::ProjectStore::new(context.bundle_root)
                    .map_err(|error| failure("bundle_invalid", error.to_string(), false))?;
                let recovery = store.recover_autosave().map_err(|error| {
                    failure(
                        "autosave_invalid",
                        format!("autosave cannot be inspected: {error}"),
                        false,
                    )
                })?;
                let Some((_generation, snapshot)) = recovery.recovered else {
                    return Err(failure(
                        "not_found",
                        "no usable autosave generation exists for this bundle".into(),
                        false,
                    ));
                };
                if snapshot.project().id() != durable.project().id() {
                    return Err(failure(
                        "identity_mismatch",
                        "autosave belongs to a different project".into(),
                        false,
                    ));
                }
                if snapshot.position().revision < durable.position().revision {
                    return Err(failure(
                        "autosave_stale",
                        "autosave is older than the served revision; recover offline to discard later history".into(),
                        false,
                    ));
                }
                (
                    served_root.clone(),
                    snapshot.position(),
                    snapshot.project().id(),
                    crate::project_switch::SwitchPlan::Restore,
                    Vec::new(),
                )
            }
            fm_protocol::ProjectSwitchOperation::Open { bundle } => {
                let path = std::path::Path::new(bundle);
                let target_store = fm_persistence::ProjectStore::new(path)
                    .map_err(|error| failure("bundle_invalid", error.to_string(), false))?;
                let manifest = target_store
                    .load()
                    .map_err(|error| failure("bundle_invalid", error.to_string(), false))?;
                let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                let target_bundle = canonical.to_str().map(str::to_owned).ok_or_else(|| {
                    failure(
                        "switch_path_invalid",
                        "target bundle path is not UTF-8".into(),
                        false,
                    )
                })?;
                if canonical == served_path {
                    return Err(failure(
                        "same_bundle",
                        "target is the served bundle; use reload or restore".into(),
                        false,
                    ));
                }
                if canonical.starts_with(served_path) || served_path.starts_with(&canonical) {
                    return Err(failure(
                        "project_locked",
                        "target bundle overlaps the served bundle".into(),
                        false,
                    ));
                }
                let clear_target_markers =
                    match crate::project_switch::inspect_target_pointer(&canonical, served_path)
                        .map_err(|error| {
                            failure(
                                "switch_marker_failed",
                                format!("target switch marker: {error}"),
                                false,
                            )
                        })? {
                        crate::project_switch::TargetPointer::Clear => Vec::new(),
                        crate::project_switch::TargetPointer::RedirectsToServed(chain) => chain,
                        crate::project_switch::TargetPointer::Conflict => {
                            return Err(failure(
                            "switch_pending",
                            "target bundle has a pending project switch; restart it before opening"
                                .into(),
                            false,
                        ));
                        }
                    };
                if target_store
                    .journal_path()
                    .try_exists()
                    .map_err(|error| failure("bundle_invalid", error.to_string(), false))?
                {
                    let scan = target_store.scan_journal().map_err(|error| {
                        if matches!(
                            error,
                            fm_persistence::StoreError::Journal(
                                fm_persistence::JournalError::Locked { .. }
                            )
                        ) {
                            failure(
                                "project_locked",
                                "target bundle is locked by another process".into(),
                                false,
                            )
                        } else {
                            failure("bundle_invalid", error.to_string(), false)
                        }
                    })?;
                    if !scan.batches().is_empty() {
                        return Err(failure(
                            "target_unapplied",
                            "target bundle has unapplied journal batches; recover it before opening".into(),
                            false,
                        ));
                    }
                }
                let target_id = manifest.project().id();
                (
                    target_bundle,
                    manifest.position(),
                    target_id,
                    crate::project_switch::SwitchPlan::Open { target: canonical },
                    clear_target_markers,
                )
            }
        };
        crate::project_switch::write_marker(context.bundle_root, &plan).map_err(|error| {
            let message = error.to_string();
            if message.contains("already pending") {
                failure("switch_pending", message, false)
            } else {
                failure("switch_marker_failed", message, false)
            }
        })?;
        for marker_root in &clear_target_markers {
            if let Err(error) = crate::project_switch::remove_marker(marker_root) {
                let _ = crate::project_switch::remove_marker(context.bundle_root);
                return Err(failure(
                    "switch_marker_failed",
                    format!("clearing stale target switch pointer: {error}"),
                    false,
                ));
            }
        }
        Ok(fm_protocol::ProjectSwitchResponse {
            protocol: request.protocol,
            request_id: request.request_id.clone(),
            kind: request.operation.kind(),
            target_bundle,
            target_identity: crate::project_switch::target_identity(target_id, target_position),
            target_revision: target_position.revision,
        })
    }

    /// Starts one admitted project bundle operation on the bundle worker
    /// thread, or returns the immediate wire error when operation capacity is
    /// exhausted or the worker cannot start.
    pub(super) fn begin_bundle_request(
        &self,
        bundle_root: &Path,
        peer_id: u64,
        request: &fm_protocol::ProjectBundleRequest,
        current_revision: u64,
    ) -> Result<(), StructuredError> {
        if self.in_flight.get() >= MAX_BUNDLE_OPS_IN_FLIGHT {
            return Err(StructuredError {
                code: "resource_exhausted".into(),
                message: "too many project bundle operations are already running".into(),
                fields: Vec::new(),
                retryable: true,
            });
        }
        let sender = self.reply_sender.clone();
        let request_id = request.request_id.clone();
        let protocol = request.protocol;
        let work_request = request.clone();
        let served_root = bundle_root.to_path_buf();
        self.in_flight.set(self.in_flight.get().saturating_add(1));
        let spawned = std::thread::Builder::new()
            .name("freemixd-bundle-ops".into())
            .spawn(move || {
                let message = match crate::bundle_ops::execute(&work_request, &served_root) {
                    Ok(outcome) => {
                        WireMessage::ProjectBundleResponse(fm_protocol::ProjectBundleResponse {
                            protocol,
                            request_id,
                            outcome,
                        })
                    }
                    Err(failure) => WireMessage::Error(ErrorMessage {
                        request_id: Some(request_id),
                        current_revision: Some(current_revision),
                        error: StructuredError {
                            code: failure.code.into(),
                            message: failure.message,
                            fields: Vec::new(),
                            retryable: failure.retryable,
                        },
                    }),
                };
                let _ = sender.send((peer_id, message));
            });
        if spawned.is_err() {
            self.in_flight.set(self.in_flight.get().saturating_sub(1));
            Err(StructuredError {
                code: "bundle_worker_unavailable".into(),
                message: "the project bundle worker could not start".into(),
                fields: Vec::new(),
                retryable: true,
            })
        } else {
            Ok(())
        }
    }

    /// Drains completed project bundle answers, accounting each as no longer
    /// in flight. The scheduler loop looks up the peer and queues each reply.
    pub(super) fn poll_bundle_replies(&self) -> Vec<(u64, WireMessage)> {
        let mut replies = Vec::new();
        loop {
            let result = self.replies.borrow_mut().try_recv();
            let Ok((peer_id, message)) = result else {
                break;
            };
            self.in_flight.set(self.in_flight.get().saturating_sub(1));
            replies.push((peer_id, message));
        }
        replies
    }

    /// Removes the switch marker staged for a reply that could not be queued.
    #[allow(clippy::unused_self)]
    pub(super) fn remove_switch_marker(&self, bundle_root: &Path) {
        let _ = crate::project_switch::remove_marker(bundle_root);
    }
}
