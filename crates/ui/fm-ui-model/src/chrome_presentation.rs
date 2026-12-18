//! Top-bar on-air summary and toast wording.
//!
//! The on-air lamps derive from the replicated recording/stream state, and
//! runtime notices are re-worded for the operator's language with bounded
//! coalescing keys. These helpers live here so any shell shows identical
//! chrome and toast wording.

use fm_protocol::{StreamRealizedState, StreamStatusMessage};

use crate::StreamStatus;
use crate::i18n::{Arg, Locale, Msg};
use crate::output_presentation::latest_stream_sample;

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

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{StreamRealizedState, StreamStatusMessage};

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
}
