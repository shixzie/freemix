//! Stream destination form draft and validation (OR-006).
//!
//! The Add / Edit destination dialog validates as the operator types with
//! the bounds the daemon applies. The draft state, secret edits, field
//! problems, and localized labels live here so any shell can render the same
//! form and submit identical requests. The destination URL never exposes a
//! typed key.

use core::fmt;

use fm_protocol::{
    DEFAULT_STREAM_TARGET_SRT_LATENCY_MS, MAX_STREAM_TARGET_BITRATE_KBPS,
    MAX_STREAM_TARGET_NAME_BYTES, MAX_STREAM_TARGET_SRT_LATENCY_MS, MIN_STREAM_TARGET_BITRATE_KBPS,
    MIN_STREAM_TARGET_SRT_LATENCY_MS, SecretEdit, StreamReconnect, StreamTargetConfig,
    StreamTargetEntry, StreamTargetProtocol, WireOutputId, WireStreamTargetId,
    srt_passphrase_is_valid,
};

use crate::i18n::{Locale, Msg};
use crate::network_stream_workflow::FieldProblem;
use crate::output_workflow::{StreamKeyProblem, stream_endpoint_problem, stream_key_problem};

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

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use fm_protocol::{MAX_STREAM_TARGET_NAME_BYTES as NAME_LIMIT, SecretEdit};

    use super::*;

    const SECRET: &str = "sk_live_secret_key";
    const PASSPHRASE: &str = "this-is-a-long-passphrase";

    fn target(value: u128) -> WireStreamTargetId {
        WireStreamTargetId::new(NonZeroU128::new(value).unwrap())
    }

    fn output(value: u128) -> WireOutputId {
        WireOutputId::from_domain(fm_types::OutputId::new(NonZeroU128::new(value).unwrap()))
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
        assert_eq!(check(&draft).unwrap().0.srt_latency_ms, None);
        assert_eq!(Blocked::Unchanged.reason(), Msg::ReasonStreamUnchanged.en());
    }
}
