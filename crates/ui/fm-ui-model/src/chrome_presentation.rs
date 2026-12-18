//! Top-bar on-air summary and toast wording.
//!
//! The on-air lamps derive from the replicated recording/stream state, and
//! runtime notices are re-worded for the operator's language with bounded
//! coalescing keys. These helpers live here so any shell shows identical
//! chrome and toast wording.

use fm_protocol::{StreamRealizedState, StreamStatusMessage};

use crate::ClientView;
use crate::StreamStatus;
use crate::edit_history::CommandRefusalNotice;
use crate::i18n::{Arg, Locale, Msg, host_message};
use crate::output_presentation::latest_stream_sample;
use crate::switching::StudioConnectionStatus;

/// On-air indicator facts for the top bar, derived only from replicated
/// state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OnAir {
    /// At least one recorder slot's authoritative desired flag is set.
    pub recording: bool,
    /// At least one stream target reports a realized Live state.
    pub stream_live: bool,
    /// At least one stream target is desired running.
    pub stream_desired: bool,
}

/// Derives the on-air summary from desired recording flags, streams and the
/// latest lossy stream-status message.
#[must_use]
pub fn on_air(
    recording_desired: &[bool],
    streams: &[StreamStatus],
    stream_status: Option<&StreamStatusMessage>,
) -> OnAir {
    let live = |stream: &StreamStatus| {
        latest_stream_sample(stream_status, stream.target)
            .map_or(stream.realized, |sample| sample.realized)
            == StreamRealizedState::Live
    };
    OnAir {
        recording: recording_desired.iter().any(|desired| *desired),
        stream_live: streams.iter().any(live),
        stream_desired: streams.iter().any(|stream| stream.desired_running),
    }
}

/// The key shared by every "Queued N command(s)" notice, so rapid clicks
/// update one toast instead of stacking one per count.
pub const QUEUED_COMMANDS_KEY: &str = "queued-commands";

/// The coalescing key of a notice whose newer versions supersede older ones.
#[must_use]
pub fn notice_key(notice: &str) -> Option<&'static str> {
    (notice.starts_with("Queued ") && notice.contains(" command(s)")).then_some(QUEUED_COMMANDS_KEY)
}

/// The operator-FIFO depth of the runtime's `Queued N command(s) in
/// operator FIFO` notice.
#[must_use]
pub fn queued_commands(notice: &str) -> Option<u64> {
    notice
        .strip_prefix("Queued ")?
        .strip_suffix(" command(s) in operator FIFO")?
        .parse()
        .ok()
}

/// Words a runtime notice in the operator's language. The Studio runtime
/// publishes notices as English text; known ones are re-worded (with real
/// plurals), and any other text is shown as published.
#[must_use]
pub fn localize_notice(locale: Locale, notice: &str) -> String {
    match queued_commands(notice) {
        Some(count) => locale.format(Msg::QueuedCommands, &[("count", Arg::Count(count))]),
        None => notice.to_owned(),
    }
}

/// Tone of the one-line status message; the shell maps it to its palette.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusTone {
    Error,
    Warning,
    Idle,
}

/// The status bar's selected message and its tone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatusMessage {
    pub text: String,
    pub tone: StatusTone,
}

/// What the status line reads from one frame's console state.
#[derive(Clone, Copy, Debug)]
pub struct StatusInput<'a> {
    pub error: Option<&'a str>,
    pub command_refusals: &'a [CommandRefusalNotice],
    pub view: Option<&'a ClientView>,
    pub uncertainty_count: usize,
    pub last_uncertainty_command: Option<&'a str>,
    pub notice: Option<&'a str>,
    pub external_notice: Option<&'a str>,
    pub connection_status: StudioConnectionStatus,
}

/// Picks the most important one-line status message: a localized refusal or
/// error, then a terminal uncertainty, then a notice, then the connection
/// state.
#[must_use]
pub fn status_message(locale: Locale, state: &StatusInput<'_>) -> StatusMessage {
    if let Some(error) = state.error {
        // A refusal the console words itself replaces its own line of the
        // error; anything else joined onto that error still shows.
        if let Some((refusal, rest)) = state
            .command_refusals
            .iter()
            .rev()
            .filter(|refusal| refusal.is_localized())
            .find_map(|refusal| Some((refusal, refusal.remainder_of(error)?)))
        {
            let mut message = refusal.text(locale, state.view);
            if let Some(rest) = rest {
                message.push_str("; ");
                message.push_str(&host_message(locale, &rest));
            }
            return StatusMessage {
                text: locale.format(Msg::StatusError, &[("message", Arg::Str(&message))]),
                tone: StatusTone::Error,
            };
        }
        return StatusMessage {
            text: locale.format(
                Msg::StatusError,
                &[("message", Arg::Str(&host_message(locale, error)))],
            ),
            tone: StatusTone::Error,
        };
    }
    if state.uncertainty_count > 0
        && let Some(command) = state.last_uncertainty_command
    {
        return StatusMessage {
            text: locale.format(
                Msg::StatusUncertain,
                &[
                    ("count", Arg::from(state.uncertainty_count)),
                    ("command", Arg::Str(command)),
                ],
            ),
            tone: StatusTone::Warning,
        };
    }
    if let Some(notice) = state.notice.or(state.external_notice) {
        return StatusMessage {
            text: locale.format(
                Msg::StatusNotice,
                &[("message", Arg::Str(&localize_notice(locale, notice)))],
            ),
            tone: StatusTone::Warning,
        };
    }
    let idle = match state.connection_status {
        StudioConnectionStatus::Ready => Msg::StatusIdleReady,
        StudioConnectionStatus::ProtocolMismatch => Msg::StatusIdleProtocol,
        StudioConnectionStatus::Failed => Msg::StatusIdleFailed,
        StudioConnectionStatus::Disconnected => Msg::StatusIdleDisconnected,
        StudioConnectionStatus::Launching
        | StudioConnectionStatus::Connecting
        | StudioConnectionStatus::Synchronizing
        | StudioConnectionStatus::Backoff => Msg::StatusIdleWaiting,
    };
    StatusMessage {
        text: locale.text(idle).to_owned(),
        tone: StatusTone::Idle,
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{RefusalReason, StreamRealizedState, StreamStatusMessage};

    use super::*;
    use crate::i18n::Language;

    #[test]
    fn on_air_uses_desired_recording_and_reported_stream_state() {
        assert_eq!(on_air(&[], &[], None), OnAir::default());
        assert!(on_air(&[false, true], &[], None).recording);
        let mut stream = StreamStatus {
            target: NonZeroU128::new(4).unwrap(),
            name: "HLS".to_owned(),
            desired_running: true,
            realized: StreamRealizedState::Starting,
            detail: None,
        };
        let air = on_air(&[], std::slice::from_ref(&stream), None);
        assert!(air.stream_desired);
        assert!(!air.stream_live);
        stream.realized = StreamRealizedState::Live;
        assert!(on_air(&[], &[stream], None).stream_live);
        let status = StreamStatusMessage {
            server: fm_protocol::ServerIdentity {
                engine_id: "e".into(),
                project_id: "p".into(),
                state_epoch: 1,
                log_id: "l".into(),
            },
            sequence: 1,
            samples: Vec::new(),
        };
        assert_eq!(on_air(&[], &[], Some(&status)), OnAir::default());
    }

    #[test]
    fn notices_are_coalesced_and_reworded_with_plurals() {
        assert_eq!(
            notice_key("Queued 3 command(s) in operator FIFO"),
            Some(QUEUED_COMMANDS_KEY)
        );
        assert_eq!(notice_key("OSC malformed=1"), None);
        assert_eq!(
            queued_commands("Queued 12 command(s) in operator FIFO"),
            Some(12)
        );
        assert_eq!(queued_commands("saved"), None);
        let notice = |count: u32| format!("Queued {count} command(s) in operator FIFO");
        assert_eq!(
            localize_notice(Locale::ENGLISH, &notice(1)),
            "1 command queued in the operator FIFO"
        );
        assert_eq!(
            localize_notice(Locale::ENGLISH, &notice(1_200)),
            "1,200 commands queued in the operator FIFO"
        );
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            localize_notice(spanish, &notice(2)),
            "2 comandos en la cola del operador"
        );
        assert_eq!(
            localize_notice(spanish, "OSC receive failed"),
            "OSC receive failed"
        );
    }

    #[test]
    fn status_line_selects_error_refusal_uncertainty_notice_then_connection() {
        let refusal = CommandRefusalNotice {
            command_id: "c1".to_owned(),
            code: "conflict".to_owned(),
            message: "the project is locked against edits".to_owned(),
            reason: Some(RefusalReason::ProjectLocked),
            issue: Some("project_locked".to_owned()),
            error: "Edit refused (project_locked): the project is locked against edits".to_owned(),
            script_run: None,
        };
        let error = format!("{}; Recording to /media/a failed", refusal.error);
        let refusals = [refusal];
        let input = StatusInput {
            error: Some(&error),
            command_refusals: &refusals,
            view: None,
            uncertainty_count: 0,
            last_uncertainty_command: None,
            notice: None,
            external_notice: None,
            connection_status: StudioConnectionStatus::Ready,
        };
        let spanish = Locale::new(Language::Spanish);
        let message = status_message(spanish, &input);
        assert_eq!(message.tone, StatusTone::Error);
        assert!(
            message.text.contains("Comando rechazado:"),
            "{}",
            message.text
        );
        assert!(
            message.text.contains("Recording to /media/a failed"),
            "{}",
            message.text
        );

        let input = StatusInput {
            error: None,
            command_refusals: &[],
            view: None,
            uncertainty_count: 2,
            last_uncertainty_command: Some("c2"),
            notice: Some("Queued 3 command(s) in operator FIFO"),
            external_notice: Some("external"),
            connection_status: StudioConnectionStatus::Ready,
        };
        let message = status_message(spanish, &input);
        assert_eq!(message.tone, StatusTone::Warning);
        assert_eq!(
            message.text,
            "2 comandos con resultado incierto; el último c2"
        );

        let input = StatusInput {
            uncertainty_count: 0,
            last_uncertainty_command: None,
            ..input
        };
        let message = status_message(Locale::ENGLISH, &input);
        assert_eq!(message.tone, StatusTone::Warning);
        assert_eq!(
            message.text,
            "NOTICE | 3 commands queued in the operator FIFO"
        );

        let input = StatusInput {
            notice: None,
            external_notice: Some("saved"),
            ..input
        };
        let message = status_message(Locale::ENGLISH, &input);
        assert_eq!(message.text, "NOTICE | saved");

        let input = StatusInput {
            external_notice: None,
            connection_status: StudioConnectionStatus::ProtocolMismatch,
            ..input
        };
        let message = status_message(Locale::ENGLISH, &input);
        assert_eq!(message.tone, StatusTone::Idle);
        assert_eq!(message.text, "Peer did not select the current protocol");
        let input = StatusInput {
            connection_status: StudioConnectionStatus::Ready,
            ..input
        };
        assert_eq!(status_message(Locale::ENGLISH, &input).text, "Ready");
    }
}
