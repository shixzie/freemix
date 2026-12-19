//! Pure recorder and stream output presentation helpers (OR-006, AU-010).
//!
//! Every row's status word, tone, and secondary detail, the section header
//! counts, transport diagnostics, and stream destination statistics are
//! derived only from replicated state. The egui shell paints these values;
//! another shell can compute identical output without a UI toolkit.

use core::fmt::Write as _;
use core::num::NonZeroU128;

use fm_protocol::{
    RecorderRealizedState, RecorderStatusSample, StreamRealizedState, StreamStatusMessage,
    StreamStatusSample,
};

use crate::health_presentation::HealthTone;
use crate::i18n::{Arg, FailedOutput, Locale, Msg};
use crate::output_workflow::StreamAction;
use crate::switching::StudioConnectionStatus;
use crate::{ClientView, StreamStatus};

/// Operator presentation of one output row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputRow {
    /// Short uppercase status for the chip.
    pub status: &'static str,
    /// Lamp and chip tone.
    pub tone: HealthTone,
    /// One-line secondary detail under the name.
    pub detail: String,
}

/// The minimum width of an output row's text column before its extra keys
/// collapse into one menu key: the status chip and a short detail whole.
pub const MIN_ROW_TEXT_WIDTH: f32 = 186.0;

/// Where a row's extra keys sit left of its Start/Stop key, and whether
/// they collapse into one menu key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowExtrasLayout {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
    pub collapsed: bool,
}

/// Places a row's extra keys left of its Start/Stop key at `key_min_x`, or
/// collapses them into a menu key of `menu_width` so the text column from
/// `text_left` keeps at least [`MIN_ROW_TEXT_WIDTH`].
#[must_use]
pub fn extras_layout(
    key_min_x: f32,
    key_top: f32,
    key_bottom: f32,
    text_left: f32,
    inline_width: f32,
    menu_width: f32,
) -> RowExtrasLayout {
    let right = key_min_x - 6.0;
    let collapsed = right - text_left - inline_width - 8.0 < MIN_ROW_TEXT_WIDTH;
    let width = if collapsed { menu_width } else { inline_width };
    RowExtrasLayout {
        left: right - width,
        right,
        top: key_top,
        bottom: key_bottom,
        collapsed,
    }
}

/// The longest leading run of `detail`'s ` · ` clauses that is at most
/// `width` wide (as `measure` reads it), so a narrow row reads `Started`
/// rather than `Started · no …`; the first clause when none fits (the
/// caller elides it).
#[must_use]
pub fn whole_clauses(detail: &str, width: f32, measure: impl Fn(&str) -> f32) -> &str {
    let mut end = detail.len();
    loop {
        let shown = &detail[..end];
        if measure(shown) <= width {
            return shown;
        }
        match shown.rfind(" · ") {
            Some(cut) if cut > 0 => end = cut,
            _ => return shown,
        }
    }
}

/// The operator-facing recording status derived only from the replicated
/// desired flag; it is never an optimistic local guess.
#[must_use]
pub const fn recording_status_label(desired: bool) -> &'static str {
    if desired {
        Msg::Recording.en()
    } else {
        Msg::Stopped.en()
    }
}

/// Pure placeholder decision: connected with a view but no configured streams.
#[must_use]
pub const fn streams_show_none_configured(
    connection_status: StudioConnectionStatus,
    has_view: bool,
    streams: &[StreamStatus],
) -> bool {
    matches!(connection_status, StudioConnectionStatus::Ready) && has_view && streams.is_empty()
}

/// Finds the latest lossy status sample for one roster target, if any.
#[must_use]
pub fn latest_stream_sample(
    status: Option<&StreamStatusMessage>,
    target: NonZeroU128,
) -> Option<&StreamStatusSample> {
    status.and_then(|message| {
        message
            .samples
            .iter()
            .find(|sample| sample.target.get() == target)
    })
}

/// Presents one recorder slot from its replicated desired flag.
#[must_use]
pub fn recorder_row(
    l: Locale,
    has_view: bool,
    desired: bool,
    pending: bool,
    realized: Option<&RecorderStatusSample>,
) -> OutputRow {
    if !has_view {
        return OutputRow {
            status: Msg::StatusNoState.en(),
            tone: HealthTone::Idle,
            detail: l.text(Msg::RowNotSynchronized).to_owned(),
        };
    }
    // What the daemon reports realized (Protocol 2.66) explains a slot that
    // cannot record or failed; otherwise the row follows the desired flag.
    match realized.map(|sample| (sample.realized, sample.failure)) {
        Some((RecorderRealizedState::Unavailable, _)) if !desired && !pending => {
            return OutputRow {
                status: Msg::RecorderNotConfigured.en(),
                tone: HealthTone::Idle,
                detail: l.text(Msg::RowRecorderNotConfigured).to_owned(),
            };
        }
        Some((RecorderRealizedState::Failed, Some(failure))) if !pending => {
            return OutputRow {
                status: Msg::ConnFailed.en(),
                tone: HealthTone::Fault,
                detail: l.output_failure(&failure, FailedOutput::Recorder),
            };
        }
        _ => {}
    }
    let status = recording_status_label(desired);
    if pending {
        return OutputRow {
            status,
            tone: HealthTone::Pending,
            detail: l.text(Msg::RowCommandPending).to_owned(),
        };
    }
    if desired {
        let mut detail = l.text(Msg::RowRecordingProgram).to_owned();
        if let Some(free) = realized.and_then(|sample| sample.free_bytes) {
            detail.push_str(" · ");
            detail.push_str(&l.format(
                Msg::RecorderFreeSpace,
                &[("free", Arg::Str(&l.bytes(free)))],
            ));
        }
        if let Some(seconds) = realized.and_then(|sample| sample.remaining_seconds) {
            detail.push_str(" · ");
            detail.push_str(&l.format(
                Msg::RecorderRemaining,
                &[(
                    "time",
                    Arg::Str(&l.seconds_tenths(seconds.saturating_mul(1_000))),
                )],
            ));
        }
        OutputRow {
            status,
            tone: HealthTone::OnAir,
            detail,
        }
    } else {
        OutputRow {
            status,
            tone: HealthTone::Idle,
            detail: l.text(Msg::RowProgramIdle).to_owned(),
        }
    }
}

/// Presents one stream target from its desired flag and realized state.
///
/// The latest lossy sample wins over the replicated last-confirmed realized
/// state. A target that is desired running but not reported live is amber,
/// never red: red means the daemon reports the target live.
#[must_use]
pub fn stream_row(
    l: Locale,
    stream: &StreamStatus,
    sample: Option<&StreamStatusSample>,
    pending: bool,
) -> OutputRow {
    let realized = sample.map_or(stream.realized, |sample| sample.realized);
    let desired = stream.desired_running;
    let (status, tone) = match realized {
        StreamRealizedState::Live if desired => (Msg::Live.en(), HealthTone::OnAir),
        StreamRealizedState::Live => (Msg::Live.en(), HealthTone::Pending),
        StreamRealizedState::Starting => (Msg::StreamStarting.en(), HealthTone::Pending),
        StreamRealizedState::WaitingToReconnect => {
            (Msg::StreamReconnecting.en(), HealthTone::Pending)
        }
        StreamRealizedState::Congested => (Msg::StreamCongested.en(), HealthTone::Pending),
        StreamRealizedState::Failed => (Msg::ConnFailed.en(), HealthTone::Fault),
        StreamRealizedState::Stopped if desired => (Msg::StreamNotLive.en(), HealthTone::Pending),
        StreamRealizedState::Stopped => (Msg::StreamOff.en(), HealthTone::Idle),
        StreamRealizedState::Unavailable if desired => {
            (Msg::StreamUnavailable.en(), HealthTone::Pending)
        }
        StreamRealizedState::Unavailable => (Msg::StreamUnavailable.en(), HealthTone::Idle),
    };
    let tone = if pending && tone != HealthTone::Fault {
        HealthTone::Pending
    } else {
        tone
    };
    let mut detail = match sample {
        Some(sample) => {
            let mut text = l.format(
                Msg::RowStreamCounters,
                &[
                    ("bytes", Arg::Str(&l.bytes(sample.muxed_bytes))),
                    ("count", Arg::Count(sample.dropped_pairs)),
                ],
            );
            if let Some(local) = sample.local {
                let _ = write!(
                    text,
                    " · {}",
                    l.format(Msg::RowSegments, &[("count", Arg::from(local.segments))])
                );
            }
            if let Some(failure) = &sample.failure {
                let _ = write!(
                    text,
                    " · {}",
                    l.output_failure(failure, FailedOutput::Stream)
                );
            }
            text
        }
        None if desired => l.text(Msg::RowRequestedNoSample).to_owned(),
        None => l.text(Msg::RowDesiredOff).to_owned(),
    };
    if pending {
        detail = format!("{} · {detail}", l.text(Msg::RowCommandPending));
    }
    OutputRow {
        status,
        tone,
        detail,
    }
}

/// What an outputs section header counts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputKind {
    /// Recorder slots, on air while recording.
    Recorders,
    /// Stream targets, on air while live.
    Streams,
}

/// Section header summary: how many rows are on air out of how many, such
/// as `2 SLOTS` or `1 / 2 RECORDING`.
#[must_use]
pub fn on_air_summary(l: Locale, on_air: usize, total: usize, kind: OutputKind) -> String {
    if on_air == 0 {
        l.format(
            match kind {
                OutputKind::Recorders => Msg::SlotsCount,
                OutputKind::Streams => Msg::TargetsCount,
            },
            &[("count", Arg::from(total))],
        )
    } else {
        l.format(
            match kind {
                OutputKind::Recorders => Msg::RecordingOfTotal,
                OutputKind::Streams => Msg::LiveOfTotal,
            },
            &[("on_air", Arg::from(on_air)), ("total", Arg::from(total))],
        )
    }
}

/// `H:MM:SS` for a duration in milliseconds.
#[must_use]
pub fn uptime_text(milliseconds: u64) -> String {
    let seconds = milliseconds / 1_000;
    format!(
        "{}:{:02}:{:02}",
        seconds / 3_600,
        (seconds / 60) % 60,
        seconds % 60
    )
}

/// The transport diagnostics under a stream row's tooltip, in the console
/// language: link state and counters from the latest sample, any failure
/// code, and local HLS playlist health. Without a sample it says so; the
/// row's own first tooltip line already names the desired and realized
/// state.
#[must_use]
pub fn stream_diagnostics_text(l: Locale, sample: Option<&StreamStatusSample>) -> String {
    let Some(sample) = sample else {
        return l.text(Msg::StreamDiagNoSample).to_owned();
    };
    let mut text = l.format(
        Msg::StreamDiagTransport,
        &[
            (
                "link",
                Arg::Str(l.text(if sample.connected {
                    Msg::StreamDiagConnected
                } else {
                    Msg::StreamDiagDisconnected
                })),
            ),
            ("bytes", Arg::Str(&l.bytes(sample.muxed_bytes))),
            ("queued", Arg::Count(sample.enqueued_pairs)),
            ("dropped", Arg::Count(sample.dropped_pairs)),
        ],
    );
    if let Some(failure) = &sample.failure {
        text.push('\n');
        let reason = l.output_failure(failure, FailedOutput::Stream);
        text.push_str(&l.format(Msg::StreamDiagFailure, &[("failure", Arg::Str(&reason))]));
    }
    if let Some(local) = sample.local {
        text.push('\n');
        text.push_str(&l.format(
            Msg::StreamDiagLocal,
            &[
                ("count", Arg::from(local.segments)),
                (
                    "target",
                    Arg::Str(&l.seconds_tenths(u64::from(local.target_duration_ms))),
                ),
                ("free", Arg::Str(&l.bytes(local.free_bytes))),
            ],
        ));
    }
    text
}

/// The destination statistics in a stream row's tooltip (OR-006): its
/// URL without the key, the output and target bitrate, whether a key is
/// stored, and from the latest sample the measured bitrate, dropped frames,
/// reconnects, uptime, and last error. Never any key text.
#[must_use]
pub fn stream_stats_text(
    l: Locale,
    view: Option<&ClientView>,
    stream: &StreamStatus,
    status: &str,
    sample: Option<&StreamStatusSample>,
) -> String {
    let mut lines = vec![l.format(Msg::StreamStatState, &[("state", Arg::Str(status))])];
    let entry = view.and_then(|view| view.stream_target(stream.target));
    if let Some(entry) = entry {
        let config = &entry.config;
        lines.push(l.format(
            Msg::StreamStatUrl,
            &[("url", Arg::Str(&config.display_url()))],
        ));
        if let Some(backup) = &config.backup_endpoint {
            lines.push(l.format(
                Msg::StreamStatBackup,
                &[(
                    "url",
                    Arg::Str(&format!("{}://{backup}", config.protocol.token())),
                )],
            ));
        }
        let output = view
            .and_then(|view| {
                view.outputs
                    .iter()
                    .find(|candidate| candidate.output == config.output.to_domain())
            })
            .map_or_else(
                || config.output.get().to_string(),
                |found| found.name.clone(),
            );
        lines.push(l.format(
            Msg::StreamStatOutput,
            &[
                ("output", Arg::Str(&output)),
                ("target", Arg::Count(u64::from(config.video_bitrate_kbps))),
            ],
        ));
        if config.protocol.carries_key() {
            lines.push(
                l.text(if entry.has_key {
                    Msg::StreamStatKeyStored
                } else {
                    Msg::StreamStatKeyMissing
                })
                .to_owned(),
            );
        }
    }
    if let Some(sample) = sample {
        lines.push(l.format(
            Msg::StreamStatLive,
            &[
                ("kbps", Arg::Count(u64::from(sample.bitrate_kbps))),
                ("dropped", Arg::Count(sample.dropped_pairs)),
                ("reconnects", Arg::Count(sample.reconnects)),
                ("uptime", Arg::Str(&uptime_text(sample.uptime_ms))),
            ],
        ));
        // The last error follows in the transport diagnostics.
    }
    lines.join("\n")
}

/// Operator-facing description of one stream action.
#[must_use]
pub fn stream_action_text(l: Locale, action: StreamAction, name: &str) -> String {
    l.format(
        match action {
            StreamAction::Start(_) => Msg::StartStreamTarget,
            StreamAction::Stop(_) => Msg::StopStreamTarget,
            StreamAction::Retry(_) => Msg::StreamRetryHover,
        },
        &[("name", Arg::Str(name))],
    )
}

#[cfg(test)]
mod tests {
    use fm_protocol::{
        OutputFailure, OutputFailureCode, StreamLocalStatus, StreamStatusSample, WireRecorderSlot,
        WireStreamTargetId,
    };

    use super::*;
    use crate::i18n::Language;

    fn stream(desired_running: bool, realized: StreamRealizedState) -> StreamStatus {
        StreamStatus {
            target: NonZeroU128::new(7).unwrap(),
            name: "Main RTMP".to_owned(),
            desired_running,
            realized,
            detail: None,
        }
    }

    fn sample(realized: StreamRealizedState) -> StreamStatusSample {
        StreamStatusSample {
            target: WireStreamTargetId::new(NonZeroU128::new(7).unwrap()),
            realized,
            connected: true,
            muxed_bytes: 3 * 1_024 * 1_024 / 2,
            enqueued_pairs: 40,
            dropped_pairs: 2,
            failure: None,
            local: None,
            bitrate_kbps: 0,
            reconnects: 0,
            uptime_ms: 0,
        }
    }

    #[test]
    fn recorder_rows_never_claim_state_without_a_view() {
        let unknown = recorder_row(Locale::ENGLISH, false, true, false, None);
        assert_eq!(unknown.status, "NO STATE");
        assert_eq!(unknown.tone, HealthTone::Idle);
        assert_eq!(
            recorder_row(Locale::ENGLISH, true, false, false, None).status,
            "STOPPED"
        );
        assert_eq!(
            recorder_row(Locale::ENGLISH, true, false, false, None).tone,
            HealthTone::Idle
        );
        let recording = recorder_row(Locale::ENGLISH, true, true, false, None);
        assert_eq!(
            (recording.status, recording.tone),
            ("RECORDING", HealthTone::OnAir)
        );
        let pending = recorder_row(Locale::ENGLISH, true, true, true, None);
        assert_eq!(
            (pending.status, pending.tone),
            ("RECORDING", HealthTone::Pending)
        );
        assert!(pending.detail.starts_with("Command pending"));
    }

    #[test]
    fn recorder_rows_show_an_unconfigured_slot_and_a_failure_reason() {
        let sample = |realized, failure| RecorderStatusSample {
            recorder: WireRecorderSlot::new(2).unwrap(),
            realized,
            elapsed_ms: 0,
            failure,
            free_bytes: None,
            remaining_seconds: None,
        };
        let unconfigured = sample(RecorderRealizedState::Unavailable, None);
        let row = recorder_row(Locale::ENGLISH, true, false, false, Some(&unconfigured));
        assert_eq!((row.status, row.tone), ("NOT CONFIGURED", HealthTone::Idle));
        assert_eq!(row.detail, "No recording folder is set for this slot");
        let spanish = Locale::new(Language::Spanish);
        let row = recorder_row(spanish, true, false, false, Some(&unconfigured));
        assert_eq!(spanish.tr(row.status), "SIN CONFIGURAR");

        let failed = sample(
            RecorderRealizedState::Failed,
            Some(OutputFailureCode::DiskFull.into()),
        );
        let row = recorder_row(Locale::ENGLISH, true, true, false, Some(&failed));
        assert_eq!((row.status, row.tone), ("FAILED", HealthTone::Fault));
        assert_eq!(row.detail, "Disk full");
        let row = recorder_row(spanish, true, true, false, Some(&failed));
        assert_eq!(row.detail, "Disco lleno");
    }

    #[test]
    fn stream_rows_are_red_only_when_reported_live() {
        let live = stream_row(
            Locale::ENGLISH,
            &stream(true, StreamRealizedState::Stopped),
            Some(&sample(StreamRealizedState::Live)),
            false,
        );
        assert_eq!((live.status, live.tone), ("LIVE", HealthTone::OnAir));
        assert_eq!(live.detail, "1.5 MB sent · 2 dropped");
        let requested = stream_row(
            Locale::ENGLISH,
            &stream(true, StreamRealizedState::Stopped),
            None,
            false,
        );
        assert_eq!(
            (requested.status, requested.tone),
            ("NOT LIVE", HealthTone::Pending)
        );
        assert_eq!(requested.detail, "Started · no stats");
        let off = stream_row(
            Locale::ENGLISH,
            &stream(false, StreamRealizedState::Stopped),
            None,
            false,
        );
        assert_eq!(
            (off.status, off.tone, off.detail.as_str()),
            ("OFF", HealthTone::Idle, "Not started")
        );
        let failed = stream_row(
            Locale::ENGLISH,
            &stream(true, StreamRealizedState::Failed),
            None,
            true,
        );
        assert_eq!((failed.status, failed.tone), ("FAILED", HealthTone::Fault));
        assert!(failed.detail.starts_with("Command pending · "));
    }

    #[test]
    fn stream_detail_names_local_segments_and_failures() {
        let mut local = sample(StreamRealizedState::Congested);
        local.local = Some(StreamLocalStatus {
            segments: 6,
            target_duration_ms: 2_000,
            free_bytes: 1,
        });
        local.failure =
            Some(OutputFailure::new(OutputFailureCode::ConnectionLost).with_exit_status(Some(1)));
        let row = stream_row(
            Locale::ENGLISH,
            &stream(true, StreamRealizedState::Live),
            Some(&local),
            false,
        );
        assert_eq!((row.status, row.tone), ("CONGESTED", HealthTone::Pending));
        assert_eq!(
            row.detail,
            "1.5 MB sent · 2 dropped · 6 seg · Connection to the server was lost (FFmpeg exited with code 1)"
        );
    }

    #[test]
    fn summaries_and_diagnostics_read_in_both_languages() {
        let en = Locale::ENGLISH;
        assert_eq!(on_air_summary(en, 0, 2, OutputKind::Recorders), "2 SLOTS");
        assert_eq!(on_air_summary(en, 1, 2, OutputKind::Streams), "1 / 2 LIVE");
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            on_air_summary(spanish, 0, 2, OutputKind::Streams),
            "2 DESTINOS"
        );
        assert_eq!(uptime_text(3_723_000), "1:02:03");
        let sample = StreamStatusSample {
            failure: Some(OutputFailureCode::StreamKeyRejected.into()),
            ..sample(StreamRealizedState::Live)
        };
        assert_eq!(stream_diagnostics_text(en, None), "No transport sample yet");
        let text = stream_diagnostics_text(en, Some(&sample));
        assert!(text.contains("Transport: connected · 1.5 MB sent"));
        assert!(text.contains("Last error: Server refused the stream key"));
        let stats = stream_stats_text(
            en,
            None,
            &stream(true, StreamRealizedState::Live),
            "LIVE",
            Some(&sample),
        );
        assert!(stats.starts_with("State: LIVE"));
        assert!(stats.contains("up 0:00:00"));
    }

    /// Regression (round 7): at 1280x720 a stream row read `Started · no
    /// …`; it drops whole clauses instead.
    #[test]
    #[allow(clippy::cast_precision_loss)] // short strings
    fn a_narrow_row_detail_drops_whole_clauses() {
        let measure = |text: &str| text.chars().count() as f32;
        let detail = "Started · no stats";
        assert_eq!(whole_clauses(detail, 40.0, measure), detail);
        assert_eq!(whole_clauses(detail, 12.0, measure), "Started");
        // Not even the first clause fits: it is kept (and elided).
        assert_eq!(whole_clauses(detail, 3.0, measure), "Started");
        assert_eq!(
            whole_clauses("Live · 6.0 Mb/s · 0 drops", 18.0, measure),
            "Live · 6.0 Mb/s"
        );
    }

    // The layout values are exact: integer pixels scaled by rational factors.
    #[allow(clippy::float_cmp)]
    #[test]
    fn row_extras_sit_left_of_keys_and_fold_in_narrow_docks() {
        // A wide row: the keys sit side by side just left of Start/Stop.
        let wide = extras_layout(742.0, 7.0, 31.0, 26.0, 130.0, 32.0);
        assert!(!wide.collapsed);
        assert_eq!(wide.left, 606.0);
        assert_eq!(wide.right, 736.0);
        assert_eq!((wide.top, wide.bottom), (7.0, 31.0));
        // A narrow dock keeps the text column and folds them into `···`.
        let narrow = extras_layout(282.0, 7.0, 31.0, 26.0, 130.0, 32.0);
        assert!(narrow.collapsed);
        assert_eq!(narrow.right - narrow.left, 32.0);
        assert_eq!(narrow.right, 276.0);
        assert_eq!(narrow.left, 244.0);
    }

    #[test]
    fn stream_action_text_words_start_stop_and_retry() {
        let target = WireStreamTargetId::new(core::num::NonZeroU128::new(2).unwrap());
        let en = Locale::ENGLISH;
        assert_eq!(
            stream_action_text(en, StreamAction::Start(target), "Twitch"),
            "Start stream target \"Twitch\""
        );
        assert_eq!(
            stream_action_text(en, StreamAction::Stop(target), "Twitch"),
            "Stop stream target \"Twitch\""
        );
        assert_eq!(
            stream_action_text(en, StreamAction::Retry(target), "Twitch"),
            "Reconnect \"Twitch\" now instead of waiting for its next retry"
        );
        let es = Locale::new(Language::Spanish);
        assert_ne!(
            stream_action_text(es, StreamAction::Retry(target), "Twitch"),
            stream_action_text(en, StreamAction::Retry(target), "Twitch")
        );
    }
}
