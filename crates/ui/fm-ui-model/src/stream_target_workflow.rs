//! Stream destination form draft and validation (OR-006).
//!
//! The Add / Edit destination dialog validates as the operator types with
//! the bounds the daemon applies. The draft state, secret edits, field
//! problems, and localized labels live here so any shell can render the same
//! form and submit identical requests. The destination URL never exposes a
//! typed key.

use core::fmt;
use core::num::NonZeroU128;

use fm_protocol::{
    DEFAULT_STREAM_TARGET_SRT_LATENCY_MS, MAX_STREAM_TARGET_BITRATE_KBPS,
    MAX_STREAM_TARGET_NAME_BYTES, MAX_STREAM_TARGET_SRT_LATENCY_MS, MIN_STREAM_TARGET_BITRATE_KBPS,
    MIN_STREAM_TARGET_SRT_LATENCY_MS, SecretEdit, StreamMode, StreamReconnect, StreamTargetConfig,
    StreamTargetEntry, StreamTargetProtocol, WireOutputId, WireStreamTargetId,
    srt_passphrase_is_valid,
};

use crate::ClientView;
use crate::StreamStatus;
use crate::i18n::{Locale, Msg};
use crate::network_stream_workflow::FieldProblem;
use crate::output_workflow::{
    OutputGate, OutputRefusal, StreamKeyProblem, StreamWorkflowState, known_stream_target_ids,
    next_stream_target_id, other_stream_target_names, stream_endpoint_problem, stream_key_problem,
    stream_target_id_is_known, stream_target_is_unchanged,
};

/// Default video bitrate of a new destination, in kilobits per second.
const DEFAULT_BITRATE_KBPS: u32 = 6_000;
/// The redaction marker, which the codec refuses as a key.
const REDACTED_KEY: &str = "***";

/// A field of the destination form, so a problem shows under it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TargetField {
    Name,
    Endpoint,
    Backup,
    Key,
    Output,
    Bitrate,
    /// The first and longest reconnect waits, checked together.
    Delays,
    Attempts,
    /// The SRT send latency.
    Latency,
    /// The SRT encryption passphrase.
    Passphrase,
}

impl TargetField {
    /// The field's label, as the form shows it.
    #[must_use]
    pub const fn label(self, protocol: StreamTargetProtocol) -> Msg {
        match self {
            Self::Name => Msg::AddInputName,
            Self::Endpoint if matches!(protocol, StreamTargetProtocol::Hls) => {
                Msg::StreamFieldDirectory
            }
            Self::Endpoint => Msg::StreamFieldEndpoint,
            Self::Backup => Msg::StreamFieldBackup,
            Self::Key => Msg::NsStreamKey,
            Self::Output => Msg::MenuOutput,
            Self::Bitrate => Msg::StreamFieldBitrate,
            Self::Delays => Msg::StreamFieldMaxDelay,
            Self::Attempts => Msg::StreamFieldAttempts,
            Self::Latency => Msg::NsLatency,
            Self::Passphrase => Msg::NsPassphrase,
        }
    }
}

/// The Add / Edit destination form. `Debug` never prints the typed key.
#[allow(clippy::struct_excessive_bools)] // each bool is one form toggle
#[derive(Clone, Eq, PartialEq)]
pub struct TargetDraft {
    pub target: WireStreamTargetId,
    /// The configuration being edited; `None` while adding.
    pub original: Option<StreamTargetConfig>,
    /// Whether the edited destination has a stored key.
    pub stored_key: bool,
    pub name: String,
    pub protocol: StreamTargetProtocol,
    pub endpoint: String,
    pub backup: String,
    pub output: Option<WireOutputId>,
    pub reconcile_on_startup: bool,
    pub bitrate_kbps: u32,
    pub initial_delay_ms: u32,
    pub max_delay_ms: u32,
    pub attempts: u32,
    pub unlimited: bool,
    /// A newly typed stream key; empty keeps a stored one when editing.
    pub key: String,
    /// Whether the key field shows what was typed.
    pub reveal_key: bool,
    /// The SRT send latency, in milliseconds.
    pub srt_latency_ms: u32,
    /// Whether the edited SRT destination has a stored passphrase.
    pub stored_passphrase: bool,
    /// Whether the SRT destination is encrypted.
    pub encrypt: bool,
    /// The SRT connection mode.
    pub srt_mode: StreamMode,
    /// A newly typed SRT passphrase; empty keeps a stored one.
    pub passphrase: String,
    /// Whether the passphrase field shows what was typed.
    pub reveal_passphrase: bool,
}

impl fmt::Debug for TargetDraft {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TargetDraft")
            .field("target", &self.target)
            .field("name", &self.name)
            .field("protocol", &self.protocol)
            .field("endpoint", &self.endpoint)
            .field("stored_key", &self.stored_key)
            .field("key", &if self.key.is_empty() { "" } else { "***" })
            .field("stored_passphrase", &self.stored_passphrase)
            .field(
                "passphrase",
                &if self.passphrase.is_empty() {
                    ""
                } else {
                    "***"
                },
            )
            .finish_non_exhaustive()
    }
}

impl TargetDraft {
    /// A fresh destination with id `target`, publishing `output`.
    #[must_use]
    pub fn new(
        l: Locale,
        target: WireStreamTargetId,
        output: Option<WireOutputId>,
        position: usize,
    ) -> Self {
        let reconnect = StreamReconnect::DEFAULT;
        Self {
            target,
            original: None,
            stored_key: false,
            name: format!("{} {position}", l.text(Msg::StreamSectionDestination)),
            protocol: StreamTargetProtocol::Rtmp,
            endpoint: String::new(),
            backup: String::new(),
            output,
            reconcile_on_startup: false,
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            initial_delay_ms: reconnect.initial_delay_ms,
            max_delay_ms: reconnect.max_delay_ms,
            attempts: reconnect.max_attempts.unwrap_or(40),
            unlimited: reconnect.max_attempts.is_none(),
            key: String::new(),
            reveal_key: false,
            srt_latency_ms: DEFAULT_STREAM_TARGET_SRT_LATENCY_MS,
            stored_passphrase: false,
            encrypt: false,
            srt_mode: StreamMode::Caller,
            passphrase: String::new(),
            reveal_passphrase: false,
        }
    }

    /// The form for editing one configured destination.
    #[must_use]
    pub fn edit(entry: &StreamTargetEntry) -> Self {
        let config = &entry.config;
        Self {
            target: entry.target,
            original: Some(config.clone()),
            stored_key: entry.has_key,
            name: config.name.clone(),
            protocol: config.protocol,
            endpoint: config.endpoint.clone(),
            backup: config.backup_endpoint.clone().unwrap_or_default(),
            output: Some(config.output),
            reconcile_on_startup: config.reconcile_on_startup,
            bitrate_kbps: config.video_bitrate_kbps,
            initial_delay_ms: config.reconnect.initial_delay_ms,
            max_delay_ms: config.reconnect.max_delay_ms,
            attempts: config.reconnect.max_attempts.unwrap_or(40),
            unlimited: config.reconnect.max_attempts.is_none(),
            key: String::new(),
            reveal_key: false,
            srt_latency_ms: config
                .srt_latency_ms
                .unwrap_or(DEFAULT_STREAM_TARGET_SRT_LATENCY_MS),
            stored_passphrase: entry.has_passphrase,
            encrypt: entry.has_passphrase,
            srt_mode: config.srt_mode.unwrap_or(StreamMode::Caller),
            passphrase: String::new(),
            reveal_passphrase: false,
        }
    }

    /// Whether this form edits an existing destination.
    #[must_use]
    pub const fn editing(&self) -> bool {
        self.original.is_some()
    }

    /// Switches the protocol; HLS keeps neither a backup server nor a key.
    pub fn set_protocol(&mut self, protocol: StreamTargetProtocol) {
        self.protocol = protocol;
        if !protocol.carries_key() {
            self.key.clear();
            self.backup.clear();
        }
        if protocol != StreamTargetProtocol::Srt {
            self.passphrase.clear();
            self.srt_mode = StreamMode::Caller;
        }
    }

    /// The SRT passphrase edit the form describes, or why the daemon would
    /// refuse it. Only an encrypted SRT destination keeps or sets one.
    ///
    /// # Errors
    ///
    /// Returns the field and English catalog reason of the invalid passphrase.
    pub fn passphrase_edit(&self) -> Result<SecretEdit, FieldProblem<TargetField>> {
        if self.protocol != StreamTargetProtocol::Srt || !self.encrypt {
            return Ok(if self.stored_passphrase {
                SecretEdit::Clear
            } else {
                SecretEdit::Keep
            });
        }
        if self.passphrase.is_empty() {
            return if self.editing() && self.stored_passphrase {
                Ok(SecretEdit::Keep)
            } else {
                Err(FieldProblem::prompt(
                    TargetField::Passphrase,
                    Msg::StreamErrPassphraseRequired.en(),
                ))
            };
        }
        if !srt_passphrase_is_valid(&self.passphrase) || self.passphrase == REDACTED_KEY {
            return Err(FieldProblem::error(
                TargetField::Passphrase,
                Msg::StreamErrPassphraseChars.en(),
            ));
        }
        Ok(SecretEdit::Set(self.passphrase.clone()))
    }

    /// The key edit the form describes, or why the daemon would refuse it.
    fn key_edit(&self) -> Result<SecretEdit, FieldProblem<TargetField>> {
        if !self.protocol.carries_key() {
            return Ok(if self.stored_key {
                SecretEdit::Clear
            } else {
                SecretEdit::Keep
            });
        }
        if self.key.is_empty() {
            return if self.editing() && self.stored_key {
                Ok(SecretEdit::Keep)
            } else {
                Err(FieldProblem::prompt(
                    TargetField::Key,
                    Msg::StreamErrKeyRequired.en(),
                ))
            };
        }
        // The shared protocol check refuses a `/`, a key under 4 bytes,
        // the redaction marker, and `&`/`?` in an SRT key.
        if let Some(problem) = stream_key_problem(self.protocol, &self.key) {
            return Err(FieldProblem::error(
                TargetField::Key,
                match problem {
                    StreamKeyProblem::Chars => Msg::StreamErrKeyChars.en(),
                    StreamKeyProblem::SrtSeparator => Msg::StreamErrKeySrt.en(),
                },
            ));
        }
        Ok(SecretEdit::Set(self.key.clone()))
    }

    /// The configuration and key edit the form describes, or the first
    /// problem (top to bottom) the daemon would refuse. `taken` holds the
    /// other destinations' names; `outputs` the show's outputs.
    ///
    /// # Errors
    ///
    /// Returns the field and English catalog reason of the first invalid value.
    pub fn checked(
        &self,
        taken: &[&str],
        outputs: &[WireOutputId],
    ) -> Result<(StreamTargetConfig, SecretEdit), FieldProblem<TargetField>> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(FieldProblem::prompt(
                TargetField::Name,
                Msg::StreamErrNameEmpty.en(),
            ));
        }
        if name.len() > MAX_STREAM_TARGET_NAME_BYTES {
            return Err(FieldProblem::error(
                TargetField::Name,
                Msg::StreamErrNameLong.en(),
            ));
        }
        if taken.iter().any(|other| other.eq_ignore_ascii_case(name)) {
            return Err(FieldProblem::error(
                TargetField::Name,
                Msg::StreamErrNameTaken.en(),
            ));
        }
        let endpoint = self.endpoint.trim();
        if let Some(reason) = stream_endpoint_problem(self.protocol, endpoint) {
            return Err(if endpoint.is_empty() {
                FieldProblem::prompt(TargetField::Endpoint, reason.en())
            } else {
                FieldProblem::error(TargetField::Endpoint, reason.en())
            });
        }
        let backup = self.backup.trim();
        let backup_endpoint = if self.protocol.carries_key() && !backup.is_empty() {
            if let Some(reason) = stream_endpoint_problem(self.protocol, backup) {
                return Err(FieldProblem::error(TargetField::Backup, reason.en()));
            }
            Some(backup.to_owned())
        } else {
            None
        };
        let stream_key = self.key_edit()?;
        let srt = self.protocol == StreamTargetProtocol::Srt;
        if srt
            && !(MIN_STREAM_TARGET_SRT_LATENCY_MS..=MAX_STREAM_TARGET_SRT_LATENCY_MS)
                .contains(&self.srt_latency_ms)
        {
            return Err(FieldProblem::error(
                TargetField::Latency,
                Msg::StreamErrLatency.en(),
            ));
        }
        self.passphrase_edit()?;
        let output = self
            .output
            .filter(|output| outputs.contains(output))
            .ok_or(FieldProblem::prompt(
                TargetField::Output,
                Msg::StreamErrOutput.en(),
            ))?;
        if !(MIN_STREAM_TARGET_BITRATE_KBPS..=MAX_STREAM_TARGET_BITRATE_KBPS)
            .contains(&self.bitrate_kbps)
        {
            return Err(FieldProblem::error(
                TargetField::Bitrate,
                Msg::StreamErrBitrate.en(),
            ));
        }
        let reconnect = StreamReconnect {
            initial_delay_ms: self.initial_delay_ms,
            max_delay_ms: self.max_delay_ms,
            max_attempts: (!self.unlimited).then_some(self.attempts),
        };
        if !(StreamReconnect {
            max_attempts: None,
            ..reconnect
        })
        .is_valid()
        {
            return Err(FieldProblem::error(
                TargetField::Delays,
                Msg::StreamErrDelays.en(),
            ));
        }
        if !reconnect.is_valid() {
            return Err(FieldProblem::error(
                TargetField::Attempts,
                Msg::StreamErrAttempts.en(),
            ));
        }
        let config = StreamTargetConfig {
            name: name.to_owned(),
            protocol: self.protocol,
            endpoint: endpoint.to_owned(),
            backup_endpoint,
            output,
            reconcile_on_startup: self.reconcile_on_startup,
            video_bitrate_kbps: self.bitrate_kbps,
            reconnect,
            srt_latency_ms: srt.then_some(self.srt_latency_ms),
            srt_mode: srt.then_some(self.srt_mode),
        };
        debug_assert!(config.is_valid());
        Ok((config, stream_key))
    }
}

/// Why the dialog cannot submit, in the order the operator fixes it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Blocked {
    /// A session gate, the padlock, or the destination's state.
    Gate(&'static str),
    /// A form field to fill in or fix.
    Field(FieldProblem<TargetField>),
    /// An edit that changes nothing.
    Unchanged,
}

impl Blocked {
    /// The English catalog reason.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Gate(reason) => reason,
            Self::Field(problem) => problem.reason,
            Self::Unchanged => Msg::ReasonStreamUnchanged.en(),
        }
    }
}

/// Replicated state and gates for opening, reconciling and submitting stream
/// destination dialogs.
#[derive(Clone, Copy, Debug)]
pub struct StreamTargetContext<'a> {
    pub gate: OutputGate,
    pub view: Option<&'a ClientView>,
    pub roster: &'a [StreamStatus],
    pub workflow: &'a StreamWorkflowState,
}

impl StreamTargetContext<'_> {
    /// Every destination id the console knows: the roster, configured entries
    /// and targets of commands still in flight.
    #[must_use]
    pub fn known_ids(&self) -> Vec<NonZeroU128> {
        known_stream_target_ids(self.roster, self.view, &self.workflow.pending_targets)
    }

    /// Why Add destination is unavailable, if it is.
    #[must_use]
    pub fn add_block(&self) -> Option<&'static str> {
        self.gate
            .resolve_stream_target_add(self.view, self.roster, self.workflow)
            .err()
            .map(OutputRefusal::english)
    }

    /// Why destination `target` cannot be edited, if it cannot.
    #[must_use]
    pub fn edit_block(&self, target: WireStreamTargetId) -> Option<&'static str> {
        self.gate
            .resolve_stream_target_edit(self.view, self.roster, self.workflow, target)
            .err()
            .map(OutputRefusal::english)
    }

    /// Why destination `target` cannot be removed, if it cannot.
    #[must_use]
    pub fn remove_block(&self, target: WireStreamTargetId) -> Option<&'static str> {
        self.gate
            .resolve_stream_target_remove(self.view, self.roster, self.workflow, target)
            .err()
            .map(OutputRefusal::english)
    }

    /// The id a new destination takes.
    #[must_use]
    pub fn next_target_id(&self) -> Option<WireStreamTargetId> {
        next_stream_target_id(self.roster, self.view, &self.workflow.pending_targets)
    }

    /// The show's output ids.
    #[must_use]
    pub fn output_ids(&self) -> Vec<WireOutputId> {
        self.view.map_or_else(Vec::new, |view| {
            view.outputs
                .iter()
                .map(|status| WireOutputId::from_domain(status.output))
                .collect()
        })
    }

    /// The names of every destination but `target`.
    #[must_use]
    pub fn other_names(&self, target: WireStreamTargetId) -> Vec<String> {
        other_stream_target_names(self.roster, self.view, target)
    }
}

/// A validated destination submission ready for the protocol intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetSubmission {
    pub target: WireStreamTargetId,
    pub config: StreamTargetConfig,
    pub stream_key: SecretEdit,
    pub srt_passphrase: SecretEdit,
}

impl TargetDraft {
    /// The intent submission for this form, or why it cannot be sent.
    ///
    /// # Errors
    ///
    /// Returns the gate, field or unchanged refusal blocking submission.
    pub fn submission(
        &self,
        context: StreamTargetContext<'_>,
    ) -> Result<TargetSubmission, Blocked> {
        let gate = if self.editing() {
            context.edit_block(self.target)
        } else {
            context.add_block()
        };
        if let Some(reason) = gate {
            return Err(Blocked::Gate(reason));
        }
        // An add whose id another console took meanwhile would reconfigure
        // that destination; [`StreamTargetsUi::reconcile`] moves the draft to
        // a free id before it can submit.
        if !self.editing()
            && stream_target_id_is_known(
                context.roster,
                context.view,
                &context.workflow.pending_targets,
                self.target,
            )
        {
            return Err(Blocked::Gate(Msg::ReasonStreamPending.en()));
        }
        let names = context.other_names(self.target);
        let taken: Vec<&str> = names.iter().map(String::as_str).collect();
        let outputs = context.output_ids();
        let (config, stream_key) = self.checked(&taken, &outputs).map_err(Blocked::Field)?;
        let srt_passphrase = self.passphrase_edit().map_err(Blocked::Field)?;
        if stream_target_is_unchanged(
            self.original.as_ref(),
            &config,
            &stream_key,
            &srt_passphrase,
        ) {
            return Err(Blocked::Unchanged);
        }
        Ok(TargetSubmission {
            target: self.target,
            config,
            stream_key,
            srt_passphrase,
        })
    }
}

/// A Remove confirmation for one destination.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoveConfirm {
    pub target: WireStreamTargetId,
    pub name: String,
    /// The destination's URL without its key.
    pub url: String,
}

/// The destination dialogs open in the console.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StreamTargetsUi {
    pub dialog: Option<TargetDraft>,
    pub remove: Option<RemoveConfirm>,
}

impl StreamTargetsUi {
    /// Opens the Add destination dialog when adding is available.
    pub fn open_add(&mut self, l: Locale, context: StreamTargetContext<'_>) {
        if context.add_block().is_some() {
            return;
        }
        let Some(target) = context.next_target_id() else {
            return;
        };
        let output = context.output_ids().first().copied();
        let names = context.other_names(target);
        let known = context.known_ids().len();
        let mut draft = TargetDraft::new(l, target, output, known + 1);
        // The first default name no other destination uses.
        for position in known + 1.. {
            draft.name = format!("{} {position}", l.text(Msg::StreamSectionDestination));
            if !names
                .iter()
                .any(|name| name.trim().eq_ignore_ascii_case(draft.name.trim()))
            {
                break;
            }
        }
        self.dialog = Some(draft);
    }

    /// Opens the Edit dialog for `target` when editing is available.
    pub fn open_edit(&mut self, context: StreamTargetContext<'_>, target: WireStreamTargetId) {
        if context.edit_block(target).is_some() {
            return;
        }
        if let Some(entry) = context
            .view
            .and_then(|view| view.stream_target(target.get()))
        {
            self.dialog = Some(TargetDraft::edit(entry));
        }
    }

    /// Opens the Remove confirmation for `target`.
    pub fn open_remove(&mut self, context: StreamTargetContext<'_>, target: WireStreamTargetId) {
        let Some(view) = context.view else {
            return;
        };
        let name = context
            .roster
            .iter()
            .find(|stream| stream.target == target.get())
            .map(|stream| stream.name.clone());
        let entry = view.stream_target(target.get());
        let Some(name) = name.or_else(|| entry.map(|entry| entry.config.name.clone())) else {
            return;
        };
        self.remove = Some(RemoveConfirm {
            target,
            name,
            url: entry.map_or_else(String::new, |entry| entry.config.display_url()),
        });
    }

    /// Closes dialogs whose destination is gone, and moves a colliding add to
    /// the next free id.
    pub fn reconcile(&mut self, context: StreamTargetContext<'_>) {
        let Some(view) = context.view else {
            return;
        };
        let gone = |target: WireStreamTargetId| {
            view.stream_target(target.get()).is_none()
                && !context
                    .roster
                    .iter()
                    .any(|stream| stream.target == target.get())
        };
        if self
            .dialog
            .as_ref()
            .is_some_and(|draft| draft.editing() && gone(draft.target))
        {
            self.dialog = None;
        }
        // Another console added a destination under this add's id: the add
        // moves to the next free id instead of reconfiguring that one.
        if let Some(draft) = self.dialog.as_mut()
            && !draft.editing()
            && context.known_ids().contains(&draft.target.get())
        {
            match context.next_target_id() {
                Some(next) => draft.target = next,
                None => self.dialog = None,
            }
        }
        if self
            .remove
            .as_ref()
            .is_some_and(|confirm| gone(confirm.target))
        {
            self.remove = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        EditHistoryStatus, EngineIdentity, FadeToBlackCurve, FadeToBlackPosition, FadeToBlackState,
        MAX_STREAM_TARGET_NAME_BYTES as NAME_LIMIT, SecretEdit,
        StreamRealizedState as ProtocolStreamRealizedState, TransitionFavoriteStatus,
    };
    use fm_types::{InputId, OutputId, ProjectId};

    use super::*;
    use crate::{
        BusSelection, EditLocks, InputLifecycleStatus, ManualTransitionStatus, OutputStatus,
        ProjectCursor, SwitcherState,
    };

    const SECRET: &str = "sk_live_secret_key";
    const PASSPHRASE: &str = "this-is-a-long-passphrase";

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn target(value: u128) -> WireStreamTargetId {
        WireStreamTargetId::new(NonZeroU128::new(value).unwrap())
    }

    fn output(value: u128) -> WireOutputId {
        WireOutputId::from_domain(OutputId::new(NonZeroU128::new(value).unwrap()))
    }

    fn gate() -> OutputGate {
        OutputGate {
            connection_status: crate::StudioConnectionStatus::Ready,
            has_view: true,
            can_transition: true,
            can_edit_project: true,
            project_locked: false,
        }
    }

    #[allow(clippy::too_many_lines)] // one complete replicated view fixture
    fn fixture_view(entries: &[StreamTargetEntry]) -> ClientView {
        let selection = BusSelection::new(input(1), input(2));
        let live = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        ClientView {
            cursor: ProjectCursor {
                project_id: ProjectId::new(NonZeroU128::new(1).unwrap()),
                engine: EngineIdentity {
                    engine_id: "e".into(),
                    state_epoch: 1,
                    log_id: "l".into(),
                },
                revision: Revision::new(1),
            },
            show_name: "Show".into(),
            inputs: vec![input(1), input(2)],
            input_names: vec!["One".into(), "Two".into()],
            outputs: vec![OutputStatus {
                output: OutputId::new(NonZeroU128::new(1).unwrap()),
                name: "Program".into(),
                aux_bus: None,
                mix_minus: None,
            }],
            input_audio_strips: Vec::new(),
            stingers: Vec::new(),
            streams: entries
                .iter()
                .map(|entry| StreamStatus {
                    target: entry.target.get(),
                    name: entry.config.name.clone(),
                    desired_running: false,
                    realized: ProtocolStreamRealizedState::Stopped,
                    detail: None,
                })
                .collect(),
            recordings: Vec::new(),
            desired_overlays: Vec::new(),
            realized_overlays: Vec::new(),
            switcher: SwitcherState {
                desired: selection,
                realized: selection,
                desired_manual_transition: ManualTransitionStatus::Inactive,
                realized_manual_transition: ManualTransitionStatus::Inactive,
                desired_fade_to_black: live,
                realized_fade_to_black: live,
                runtime_generation: Some(1),
            },
            edit_locks: EditLocks::default(),
            edit_history: EditHistoryStatus::EMPTY,
            transition_favorites: TransitionFavoriteStatus::defaults(),
            input_lifecycle: vec![
                InputLifecycleStatus::default(),
                InputLifecycleStatus::default(),
            ],
            input_categories: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            scope_monitor: fm_protocol::WireScopeMonitorSettings::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: Vec::new(),
            frozen_inputs: Vec::new(),
            display_outputs: Vec::new(),
            display_output_states: Vec::new(),
            display_inventory: None,
            network_streams: Vec::new(),
            capture_inputs: Vec::new(),
            capture_inventory: None,
            system_audio_inputs: Vec::new(),
            system_audio_inventory: None,
            audio_output_inventory: None,
            web_access: None,
            still_inputs: BTreeMap::new(),
            paged: BTreeMap::new(),
            screen_capture_inputs: Vec::new(),
            screen_capture_inventory: None,
            stream_targets: entries.to_vec(),
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    fn entry(value: u128, name: &str, protocol: StreamTargetProtocol) -> StreamTargetEntry {
        StreamTargetEntry {
            target: target(value),
            has_key: false,
            has_passphrase: false,
            ladder_rungs: 0,
            config: StreamTargetConfig {
                name: name.into(),
                protocol,
                endpoint: match protocol {
                    StreamTargetProtocol::Hls => "/var/hls".into(),
                    StreamTargetProtocol::Srt => "srt.example:9000".into(),
                    _ => "ingest.example/live".into(),
                },
                backup_endpoint: None,
                output: output(1),
                reconcile_on_startup: false,
                video_bitrate_kbps: 6_000,
                reconnect: StreamReconnect::DEFAULT,
                srt_latency_ms: (protocol == StreamTargetProtocol::Srt)
                    .then_some(DEFAULT_STREAM_TARGET_SRT_LATENCY_MS),
                srt_mode: (protocol == StreamTargetProtocol::Srt).then_some(StreamMode::Caller),
            },
        }
    }

    fn new_draft(protocol: StreamTargetProtocol, endpoint: &str, key: &str) -> TargetDraft {
        let mut draft = TargetDraft::new(Locale::ENGLISH, target(3), Some(output(1)), 3);
        draft.set_protocol(protocol);
        draft.endpoint = endpoint.to_owned();
        draft.key = key.to_owned();
        draft
    }

    fn check(
        draft: &TargetDraft,
    ) -> Result<(StreamTargetConfig, SecretEdit), FieldProblem<TargetField>> {
        draft.checked(&["Twitch"], &[output(1)])
    }

    #[test]
    fn a_new_network_destination_needs_a_key_and_hls_takes_none() {
        let missing = check(&new_draft(
            StreamTargetProtocol::Rtmp,
            "ingest.example/live",
            "",
        ))
        .unwrap_err();
        assert_eq!(missing.field, TargetField::Key);
        assert!(missing.prompt);
        let (config, key) = check(&new_draft(
            StreamTargetProtocol::Rtmps,
            "ingest.example/live",
            SECRET,
        ))
        .unwrap();
        assert_eq!(key, SecretEdit::Set(SECRET.to_owned()));
        assert_eq!(config.display_url(), "rtmps://ingest.example/live");
        assert!(!config.display_url().contains(SECRET));
        let mut hls = new_draft(StreamTargetProtocol::Rtmp, "/var/hls", SECRET);
        hls.backup = "backup.example/live".into();
        hls.set_protocol(StreamTargetProtocol::Hls);
        assert!(hls.key.is_empty() && hls.backup.is_empty());
        let (config, key) = check(&hls).unwrap();
        assert_eq!(key, SecretEdit::Keep);
        assert_eq!(config.backup_endpoint, None);
        assert_eq!(
            check(&new_draft(
                StreamTargetProtocol::Srt,
                "srt.example:9000",
                "key&b"
            ))
            .unwrap_err()
            .reason,
            Msg::StreamErrKeySrt.en()
        );
        assert_eq!(
            check(&new_draft(
                StreamTargetProtocol::Rtmp,
                "ingest.example/live",
                "has space"
            ))
            .unwrap_err()
            .field,
            TargetField::Key
        );
    }

    #[test]
    fn editing_a_keyed_destination_keeps_its_key_unless_one_is_typed() {
        let mut stored = entry(1, "Twitch", StreamTargetProtocol::Rtmp);
        stored.has_key = true;
        let mut draft = TargetDraft::edit(&stored);
        assert_eq!(draft.key, "");
        assert_eq!(
            draft.checked(&[], &[output(1)]).unwrap().1,
            SecretEdit::Keep
        );
        draft.bitrate_kbps = 8_000;
        let (config, key) = draft.checked(&[], &[output(1)]).unwrap();
        assert_eq!(config.video_bitrate_kbps, 8_000);
        assert_eq!(key, SecretEdit::Keep);
        draft.key = SECRET.into();
        let (_, key) = draft.checked(&[], &[output(1)]).unwrap();
        assert_eq!(key, SecretEdit::Set(SECRET.into()));
        draft.set_protocol(StreamTargetProtocol::Hls);
        draft.endpoint = "/var/hls".into();
        let (_, key) = draft.checked(&[], &[output(1)]).unwrap();
        assert_eq!(key, SecretEdit::Clear);
        let hls = entry(2, "Local", StreamTargetProtocol::Hls);
        let mut draft = TargetDraft::edit(&hls);
        draft.set_protocol(StreamTargetProtocol::Rtmp);
        draft.endpoint = "ingest.example/live".into();
        assert_eq!(check(&draft).unwrap_err().field, TargetField::Key);
        draft.key = SECRET.into();
        assert!(!format!("{draft:?}").contains(SECRET));
        assert_eq!(TargetField::Name.label(draft.protocol), Msg::AddInputName);
    }

    #[test]
    fn keys_the_daemon_refuses_are_refused_in_the_form() {
        for refused in ["a/b-key", "abc", "***"] {
            let problem = check(&new_draft(
                StreamTargetProtocol::Rtmp,
                "ingest.example/live",
                refused,
            ))
            .unwrap_err();
            assert_eq!(problem.field, TargetField::Key, "{refused}");
            assert_eq!(problem.reason, Msg::StreamErrKeyChars.en(), "{refused}");
        }
        assert!(
            check(&new_draft(
                StreamTargetProtocol::Rtmp,
                "ingest.example/live",
                "abcd"
            ))
            .is_ok()
        );
    }

    #[test]
    fn form_problems_name_their_field_with_the_daemons_bounds() {
        let ok = new_draft(
            StreamTargetProtocol::Rtmp,
            "ingest.example/live",
            "live-key",
        );
        assert!(check(&ok).is_ok());
        let mut taken = ok.clone();
        taken.name = "TWITCH".into();
        assert_eq!(
            check(&taken).unwrap_err().reason,
            Msg::StreamErrNameTaken.en()
        );
        let mut blank = ok.clone();
        blank.name = "  ".into();
        assert!(check(&blank).unwrap_err().prompt);
        let mut long = ok.clone();
        long.name = "x".repeat(NAME_LIMIT + 1);
        assert_eq!(check(&long).unwrap_err().field, TargetField::Name);
        let mut backup = ok.clone();
        backup.backup = "backup.example".into();
        assert_eq!(check(&backup).unwrap_err().field, TargetField::Backup);
        let mut bitrate = ok.clone();
        bitrate.bitrate_kbps = 999;
        assert_eq!(check(&bitrate).unwrap_err().field, TargetField::Bitrate);
        let mut delays = ok.clone();
        delays.initial_delay_ms = 5_000;
        delays.max_delay_ms = 1_000;
        assert_eq!(check(&delays).unwrap_err().field, TargetField::Delays);
        let mut attempts = ok.clone();
        attempts.attempts = 0;
        assert_eq!(check(&attempts).unwrap_err().field, TargetField::Attempts);
        attempts.unlimited = true;
        assert_eq!(check(&attempts).unwrap().0.reconnect.max_attempts, None);
        let mut no_output = ok;
        no_output.output = Some(output(9));
        assert_eq!(check(&no_output).unwrap_err().field, TargetField::Output);
    }

    #[test]
    fn srt_drafts_send_their_latency_and_a_secret_passphrase() {
        let mut draft = new_draft(StreamTargetProtocol::Srt, "srt.example:9000", "stream-id");
        let (config, _) = check(&draft).unwrap();
        assert_eq!(
            config.srt_latency_ms,
            Some(DEFAULT_STREAM_TARGET_SRT_LATENCY_MS)
        );
        assert_eq!(config.srt_mode, Some(StreamMode::Caller));
        draft.srt_mode = StreamMode::Listener;
        assert_eq!(
            check(&draft).unwrap().0.srt_mode,
            Some(StreamMode::Listener)
        );
        draft.srt_mode = StreamMode::Rendezvous;
        assert_eq!(
            draft.checked(&["Twitch"], &[output(1)]).unwrap().0.srt_mode,
            Some(StreamMode::Rendezvous)
        );
        draft.srt_mode = StreamMode::Caller;
        assert_eq!(draft.passphrase_edit(), Ok(SecretEdit::Keep));
        draft.srt_latency_ms = 19;
        assert_eq!(check(&draft).unwrap_err().field, TargetField::Latency);
        draft.srt_latency_ms = 400;
        draft.encrypt = true;
        let missing = check(&draft).unwrap_err();
        assert_eq!(
            (missing.field, missing.prompt),
            (TargetField::Passphrase, true)
        );
        for refused in ["short", "has a space inside", "***"] {
            draft.passphrase = refused.into();
            assert_eq!(check(&draft).unwrap_err().field, TargetField::Passphrase);
        }
        draft.passphrase = PASSPHRASE.into();
        assert_eq!(check(&draft).unwrap().0.srt_latency_ms, Some(400));
        assert_eq!(
            draft.passphrase_edit(),
            Ok(SecretEdit::Set(PASSPHRASE.into()))
        );
        assert!(!format!("{draft:?}").contains(PASSPHRASE));
        draft.set_protocol(StreamTargetProtocol::Rtmp);
        draft.endpoint = "ingest.example/live".into();
        assert_eq!(draft.passphrase, "");
        assert_eq!(draft.srt_mode, StreamMode::Caller);
        let (config, _) = check(&draft).unwrap();
        assert_eq!(config.srt_latency_ms, None);
        assert_eq!(config.srt_mode, None);
        assert_eq!(Blocked::Unchanged.reason(), Msg::ReasonStreamUnchanged.en());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one dialog lifecycle scenario
    fn dialog_state_and_submission_share_gates_and_move_colliding_adds() {
        let mut stored = entry(1, "Twitch", StreamTargetProtocol::Rtmp);
        stored.has_key = true;
        let mut view = fixture_view(core::slice::from_ref(&stored));
        let roster = view.streams.clone();
        let workflow = StreamWorkflowState::new(Vec::new(), false, Vec::new());
        let context = StreamTargetContext {
            gate: gate(),
            view: Some(&view),
            roster: &roster,
            workflow: &workflow,
        };

        let mut ui = StreamTargetsUi::default();
        ui.open_add(Locale::ENGLISH, context);
        let draft = ui.dialog.as_ref().unwrap();
        assert_eq!(draft.target, target(2));
        assert_eq!(draft.output, Some(output(1)));
        assert_eq!(draft.name, "Destination 2");
        ui.open_remove(context, target(1));
        let confirm = ui.remove.as_ref().unwrap();
        assert_eq!(confirm.name, "Twitch");
        assert_eq!(confirm.url, "rtmp://ingest.example/live");

        let mut draft = ui.dialog.clone().unwrap();
        draft.endpoint = "ingest.example/live".into();
        draft.key = SECRET.into();
        let submission = draft.submission(context).unwrap();
        assert_eq!(submission.target, target(2));
        assert_eq!(submission.config.output, output(1));
        assert_eq!(submission.stream_key, SecretEdit::Set(SECRET.into()));
        assert_eq!(submission.srt_passphrase, SecretEdit::Keep);

        let theirs = entry(2, "Theirs", StreamTargetProtocol::Rtmp);
        view.stream_targets.push(theirs);
        view.streams.push(StreamStatus {
            target: target(2).get(),
            name: "Theirs".into(),
            desired_running: false,
            realized: ProtocolStreamRealizedState::Stopped,
            detail: None,
        });
        let roster2 = view.streams.clone();
        let context2 = StreamTargetContext {
            gate: gate(),
            view: Some(&view),
            roster: &roster2,
            workflow: &workflow,
        };
        assert_eq!(
            draft.submission(context2),
            Err(Blocked::Gate(Msg::ReasonStreamPending.en()))
        );
        ui.dialog = Some(draft);
        ui.reconcile(context2);
        assert_eq!(ui.dialog.as_ref().unwrap().target, target(3));
        assert_eq!(ui.dialog.as_ref().unwrap().key, SECRET);

        ui.open_edit(context2, target(1));
        let mut edit = ui.dialog.clone().unwrap();
        assert_eq!(edit.name, "Twitch");
        assert_eq!(edit.submission(context2), Err(Blocked::Unchanged));
        edit.bitrate_kbps = 8_000;
        assert_eq!(
            edit.submission(context2).unwrap().config.video_bitrate_kbps,
            8_000
        );

        let locked = StreamTargetContext {
            gate: OutputGate {
                project_locked: true,
                ..gate()
            },
            ..context2
        };
        let mut locked_ui = StreamTargetsUi::default();
        locked_ui.open_add(Locale::ENGLISH, locked);
        assert!(locked_ui.dialog.is_none());
        locked_ui.open_edit(locked, target(1));
        assert!(locked_ui.dialog.is_none());
        assert_eq!(
            edit.submission(locked),
            Err(Blocked::Gate(Msg::ReasonProjectLocked.en()))
        );

        ui.reconcile(context2);
        view.stream_targets.clear();
        view.streams.clear();
        let gone_roster: Vec<StreamStatus> = Vec::new();
        let gone = StreamTargetContext {
            gate: gate(),
            view: Some(&view),
            roster: &gone_roster,
            workflow: &workflow,
        };
        ui.reconcile(gone);
        assert!(ui.remove.is_none());
    }
}
