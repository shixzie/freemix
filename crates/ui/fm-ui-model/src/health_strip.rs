//! Toolkit-free health-strip throughput tracking and lamp presentation.
//!
//! The status bar's health strip derives Program/Preview feed freshness,
//! audio meter freshness, stream throughput/drops and local HLS disk space
//! from state the console already receives. Throughput is measured between
//! transport samples, and each lamp's label, tone and help live here so any
//! shell shows identical health wording.

use std::time::{Duration, Instant};

use fm_protocol::{
    DaemonHealth, MonitorTap, SourceSyncStatusMessage, StreamRealizedState, StreamStatusMessage,
    WireInputId, WireStreamTargetId,
};

use crate::StreamStatus;
use crate::health_presentation::{
    HealthItem, HealthTone, daemon_health_items, source_sync_health_item,
};
use crate::i18n::{Arg, Locale, Msg};
use crate::monitor_frames::MonitorTapStatus;
use crate::output_presentation::latest_stream_sample;

/// Meter messages older than this read as stale, like the mixer header.
pub const METERS_STALE_AFTER: Duration =
    Duration::from_millis(crate::meter_ballistics::METER_STALE_AFTER_MS as u64);
/// Throughput is unknown once no transport sample has arrived for this long.
pub const RATE_STALE_AFTER: Duration = Duration::from_secs(5);
/// Samples closer together than this are too noisy to measure a rate from.
pub const MIN_RATE_WINDOW: Duration = Duration::from_millis(200);
/// Free HLS disk space below this reads amber.
pub const DISK_LOW_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Free HLS disk space below this reads as a fault.
pub const DISK_CRITICAL_BYTES: u64 = 512 * 1024 * 1024;

/// Byte-counter history of one stream target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TargetRate {
    target: WireStreamTargetId,
    bytes: u64,
    at: Instant,
    bits_per_second: Option<u64>,
}

/// Arrival times the strip needs across frames.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HealthTracker {
    meters: Option<(u64, Instant)>,
    /// The latest `health_status` sequence and when it arrived (RC-015).
    daemon_health: Option<(u64, Instant)>,
    stream_sequence: Option<u64>,
    stream_at: Option<Instant>,
    rates: Vec<TargetRate>,
}

impl HealthTracker {
    /// Records this frame's meter, daemon-health and stream messages observed
    /// at `now`.
    pub fn observe(
        &mut self,
        meters_sequence: Option<u64>,
        daemon_health_sequence: Option<u64>,
        stream_status: Option<&StreamStatusMessage>,
        now: Instant,
    ) {
        match meters_sequence {
            Some(sequence) if self.meters.map(|(seen, _)| seen) != Some(sequence) => {
                self.meters = Some((sequence, now));
            }
            Some(_) => {}
            None => self.meters = None,
        }
        match daemon_health_sequence {
            Some(sequence) if self.daemon_health.map(|(seen, _)| seen) != Some(sequence) => {
                self.daemon_health = Some((sequence, now));
            }
            Some(_) => {}
            None => self.daemon_health = None,
        }
        let Some(status) = stream_status else {
            self.stream_sequence = None;
            self.stream_at = None;
            self.rates.clear();
            return;
        };
        if self.stream_sequence == Some(status.sequence) {
            return;
        }
        self.stream_sequence = Some(status.sequence);
        self.stream_at = Some(now);
        let mut next = Vec::with_capacity(status.samples.len());
        for sample in &status.samples {
            let previous = self
                .rates
                .iter()
                .find(|rate| rate.target == sample.target)
                .copied();
            next.push(match previous {
                // Too soon to measure: keep the earlier reference point.
                Some(previous)
                    if sample.muxed_bytes >= previous.bytes
                        && now.saturating_duration_since(previous.at) < MIN_RATE_WINDOW =>
                {
                    previous
                }
                Some(previous) if sample.muxed_bytes >= previous.bytes => {
                    let elapsed = now.saturating_duration_since(previous.at);
                    let bits = u128::from(sample.muxed_bytes - previous.bytes) * 8;
                    let rate = bits * 1_000 / elapsed.as_millis().max(1);
                    TargetRate {
                        target: sample.target,
                        bytes: sample.muxed_bytes,
                        at: now,
                        bits_per_second: Some(u64::try_from(rate).unwrap_or(u64::MAX)),
                    }
                }
                // A new target, or a counter that restarted: no rate yet.
                _ => TargetRate {
                    target: sample.target,
                    bytes: sample.muxed_bytes,
                    at: now,
                    bits_per_second: None,
                },
            });
        }
        self.rates = next;
    }

    /// When the latest audio-meter message arrived.
    #[must_use]
    pub fn meters_at(&self) -> Option<Instant> {
        self.meters.map(|(_, at)| at)
    }

    /// When the latest daemon-health report arrived.
    #[must_use]
    pub fn daemon_health_at(&self) -> Option<Instant> {
        self.daemon_health.map(|(_, at)| at)
    }

    /// Total measured throughput across targets, while transport samples
    /// are current and at least one target has a measured rate.
    #[must_use]
    pub fn total_bits_per_second(&self, now: Instant) -> Option<u64> {
        let current = self
            .stream_at
            .is_some_and(|at| now.saturating_duration_since(at) < RATE_STALE_AFTER);
        if !current {
            return None;
        }
        self.rates
            .iter()
            .filter_map(|rate| rate.bits_per_second)
            .reduce(u64::saturating_add)
    }
}

/// `850 kb/s` below one megabit, else `4.6 Mb/s` (decimal units, as
/// broadcast encoders quote bitrates).
#[must_use]
pub fn format_bitrate(l: Locale, bits_per_second: u64) -> String {
    if bits_per_second < 1_000_000 {
        l.format(
            Msg::BitrateKbps,
            &[("value", Arg::Count(bits_per_second / 1_000))],
        )
    } else {
        #[allow(clippy::cast_precision_loss)] // display only
        let megabits = bits_per_second as f64 / 1_000_000.0;
        l.format(
            Msg::BitrateMbps,
            &[("value", Arg::Str(&l.decimal(megabits, 1)))],
        )
    }
}

fn age_text(l: Locale, age: Duration) -> String {
    l.seconds_tenths(u64::try_from(age.as_millis()).unwrap_or(u64::MAX))
}

/// Catalog words of one monitor tap's feed lamp.
struct FeedWords {
    live: Msg,
    stale: Msg,
    none: Msg,
    hover: Msg,
    none_hover: Msg,
}

const fn feed_words(tap: MonitorTap) -> FeedWords {
    match tap {
        MonitorTap::Program => FeedWords {
            live: Msg::HealthFeedLive,
            stale: Msg::HealthFeedStale,
            none: Msg::HealthFeedNone,
            hover: Msg::HealthFeedHover,
            none_hover: Msg::HealthFeedNoneHover,
        },
        MonitorTap::Preview => FeedWords {
            live: Msg::HealthPreviewFeedLive,
            stale: Msg::HealthPreviewFeedStale,
            none: Msg::HealthPreviewFeedNone,
            hover: Msg::HealthPreviewFeedHover,
            none_hover: Msg::HealthPreviewFeedNoneHover,
        },
    }
}

/// One monitor tap's feed lamp: unlit while disconnected, unavailable, or
/// before its first complete frame; green while classified current; amber once
/// the frame is stale.
#[must_use]
pub fn feed_item(l: Locale, monitor: MonitorTapStatus, tap: MonitorTap) -> HealthItem {
    let words = feed_words(tap);
    let status = monitor.status;
    if !status.state.has_picture() {
        return HealthItem {
            label: l.text(words.none).to_owned(),
            tone: HealthTone::Idle,
            hover: l.text(words.none_hover).to_owned(),
        };
    }
    let age = Duration::from_millis(status.age_ms.unwrap_or(0));
    let age_text = age_text(l, age);
    let lapsed = status.state.is_stale();
    HealthItem {
        label: if lapsed {
            l.format(words.stale, &[("age", Arg::Str(&age_text))])
        } else {
            l.text(words.live).to_owned()
        },
        tone: if lapsed {
            HealthTone::Pending
        } else {
            HealthTone::Ready
        },
        hover: l.format(
            words.hover,
            &[
                ("width", Arg::Plain(u64::from(monitor.width))),
                ("height", Arg::Plain(u64::from(monitor.height))),
                ("age", Arg::Str(&age_text)),
            ],
        ),
    }
}

/// The audio-meter freshness lamp.
#[must_use]
pub fn meters_item(l: Locale, tracker: &HealthTracker, now: Instant) -> HealthItem {
    let Some((_, at)) = tracker.meters else {
        return HealthItem {
            label: l.text(Msg::HealthMetersNone).to_owned(),
            tone: HealthTone::Idle,
            hover: l.text(Msg::MetersUnavailableHover).to_owned(),
        };
    };
    let age = now.saturating_duration_since(at);
    let stale = age > METERS_STALE_AFTER;
    HealthItem {
        label: l
            .text(if stale {
                Msg::HealthMetersStale
            } else {
                Msg::HealthMetersLive
            })
            .to_owned(),
        tone: if stale {
            HealthTone::Pending
        } else {
            HealthTone::Ready
        },
        hover: l.format(
            Msg::HealthMetersHover,
            &[("age", Arg::Str(&age_text(l, age)))],
        ),
    }
}

/// The stream throughput lamp and, once any A/V pair dropped, its drop lamp.
#[must_use]
pub fn stream_items(
    l: Locale,
    streams: &[StreamStatus],
    stream_status: Option<&StreamStatusMessage>,
    tracker: &HealthTracker,
    now: Instant,
) -> Vec<HealthItem> {
    let realized = |stream: &StreamStatus| {
        latest_stream_sample(stream_status, stream.target)
            .map_or(stream.realized, |sample| sample.realized)
    };
    let live = streams
        .iter()
        .filter(|stream| realized(stream) == StreamRealizedState::Live)
        .count();
    let desired = streams.iter().any(|stream| stream.desired_running);
    let dropped: u64 = stream_status.map_or(0, |status| {
        status
            .samples
            .iter()
            .map(|sample| sample.dropped_pairs)
            .fold(0, u64::saturating_add)
    });
    let rate = tracker.total_bits_per_second(now);
    let rate_text = rate.map(|rate| format_bitrate(l, rate));
    let rate_detail = rate_text.as_ref().map_or_else(
        || l.text(Msg::HealthRateUnknown).to_owned(),
        |rate| l.format(Msg::HealthRateMeasured, &[("rate", Arg::Str(rate))]),
    );
    let tone = if live > 0 {
        HealthTone::OnAir
    } else if desired {
        HealthTone::Pending
    } else {
        HealthTone::Idle
    };
    let mut items = vec![HealthItem {
        label: rate_text.as_ref().map_or_else(
            || l.text(Msg::HealthStreamUnknown).to_owned(),
            |rate| l.format(Msg::HealthStream, &[("rate", Arg::Str(rate))]),
        ),
        tone,
        hover: l.format(
            Msg::HealthStreamHover,
            &[
                ("live", Arg::from(live)),
                ("total", Arg::from(streams.len())),
                ("rate", Arg::Str(&rate_detail)),
                ("dropped", Arg::Count(dropped)),
            ],
        ),
    }];
    if dropped > 0 {
        items.push(HealthItem {
            label: l.format(Msg::HealthDropped, &[("count", Arg::Count(dropped))]),
            tone: HealthTone::Pending,
            hover: l.format(Msg::HealthDroppedHover, &[("count", Arg::Count(dropped))]),
        });
    }
    items
}

/// The local HLS disk-space lamp, when any local output reports free space.
#[must_use]
pub fn disk_item(l: Locale, stream_status: Option<&StreamStatusMessage>) -> Option<HealthItem> {
    let free = stream_status?
        .samples
        .iter()
        .filter_map(|sample| sample.local)
        .map(|local| local.free_bytes)
        // Zero means the daemon could not query the filesystem.
        .filter(|free| *free > 0)
        .min()?;
    let text = l.bytes(free);
    Some(HealthItem {
        label: l.format(Msg::HealthDisk, &[("free", Arg::Str(&text))]),
        tone: if free < DISK_CRITICAL_BYTES {
            HealthTone::Fault
        } else if free < DISK_LOW_BYTES {
            HealthTone::Pending
        } else {
            HealthTone::Ready
        },
        hover: l.format(Msg::HealthDiskHover, &[("free", Arg::Str(&text))]),
    })
}

/// Replicated state and arrival tracking for one health-strip reading.
#[derive(Clone, Copy)]
pub struct HealthStripInputs<'a> {
    pub monitors: &'a [MonitorTapStatus; 2],
    pub streams: &'a [StreamStatus],
    pub stream_status: Option<&'a StreamStatusMessage>,
    pub source_sync: Option<&'a SourceSyncStatusMessage>,
    pub daemon_health: Option<&'a DaemonHealth>,
    pub tracker: &'a HealthTracker,
    pub now: Instant,
}

/// The strip's lamps in reading order: Program and Preview feeds, audio
/// meters, stream throughput/drops when the show has stream targets, local
/// HLS disk space when reported, the live source-sync lamp when sources are
/// reported, and the daemon's CPU/GPU/alert lamps when health is reported.
#[must_use]
pub fn health_items(
    l: Locale,
    inputs: HealthStripInputs<'_>,
    source_name: impl Fn(WireInputId) -> String,
) -> Vec<HealthItem> {
    let monitors = inputs.monitors;
    let mut items = vec![
        feed_item(
            l,
            monitors[MonitorTap::Program.index()],
            MonitorTap::Program,
        ),
        feed_item(
            l,
            monitors[MonitorTap::Preview.index()],
            MonitorTap::Preview,
        ),
        meters_item(l, inputs.tracker, inputs.now),
    ];
    if !inputs.streams.is_empty() {
        items.extend(stream_items(
            l,
            inputs.streams,
            inputs.stream_status,
            inputs.tracker,
            inputs.now,
        ));
    }
    if let Some(item) = disk_item(l, inputs.stream_status) {
        items.push(item);
    }
    if let Some(status) = inputs.source_sync
        && let Some(item) = source_sync_health_item(l, &status.sources, source_name)
    {
        items.push(item);
    }
    let health_age = inputs
        .tracker
        .daemon_health_at()
        .map(|at| inputs.now.saturating_duration_since(at));
    items.extend(daemon_health_items(l, inputs.daemon_health, health_age));
    items
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{ServerIdentity, StreamStatusMessage, StreamStatusSample};

    use super::*;
    use crate::i18n::Language;

    fn target(id: u128) -> WireStreamTargetId {
        WireStreamTargetId::new(NonZeroU128::new(id).unwrap())
    }

    fn server() -> ServerIdentity {
        ServerIdentity {
            engine_id: "e".to_owned(),
            project_id: "1".to_owned(),
            state_epoch: 1,
            log_id: "l".to_owned(),
        }
    }

    fn sample(id: u128, realized: StreamRealizedState, bytes: u64) -> StreamStatusSample {
        StreamStatusSample {
            target: target(id),
            realized,
            connected: true,
            muxed_bytes: bytes,
            enqueued_pairs: 0,
            dropped_pairs: 0,
            failure: None,
            local: None,
            bitrate_kbps: 0,
            reconnects: 0,
            uptime_ms: 0,
        }
    }

    fn status(sequence: u64, samples: Vec<StreamStatusSample>) -> StreamStatusMessage {
        StreamStatusMessage {
            server: server(),
            sequence,
            samples,
        }
    }

    fn stream(id: u128, desired_running: bool) -> StreamStatus {
        StreamStatus {
            target: NonZeroU128::new(id).unwrap(),
            name: format!("Stream {id}"),
            desired_running,
            realized: StreamRealizedState::Stopped,
            detail: None,
        }
    }

    #[test]
    fn bitrates_read_in_kilobits_then_megabits() {
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(format_bitrate(Locale::ENGLISH, 0), "0 kb/s");
        assert_eq!(format_bitrate(Locale::ENGLISH, 850_400), "850 kb/s");
        assert_eq!(format_bitrate(Locale::ENGLISH, 4_560_000), "4.6 Mb/s");
        assert_eq!(format_bitrate(spanish, 4_560_000), "4,6 Mb/s");
    }

    #[test]
    fn throughput_is_measured_between_transport_samples() {
        let start = Instant::now();
        let mut tracker = HealthTracker::default();
        let first = status(1, vec![sample(1, StreamRealizedState::Live, 0)]);
        tracker.observe(None, None, Some(&first), start);
        // One sample: nothing to measure against yet.
        assert_eq!(tracker.total_bits_per_second(start), None);
        // The same message again is not a new sample.
        tracker.observe(None, None, Some(&first), start + Duration::from_secs(1));
        assert_eq!(tracker.total_bits_per_second(start), None);
        // 500 000 bytes in one second is 4 Mb/s.
        let second_message = status(
            2,
            vec![
                sample(1, StreamRealizedState::Live, 500_000),
                sample(2, StreamRealizedState::Live, 10),
            ],
        );
        let second = start + Duration::from_secs(1);
        tracker.observe(None, None, Some(&second_message), second);
        assert_eq!(tracker.total_bits_per_second(second), Some(4_000_000));
        let streams = [stream(1, true)];
        let items = stream_items(
            Locale::ENGLISH,
            &streams,
            Some(&second_message),
            &tracker,
            second,
        );
        assert_eq!(items[0].label, "TX 4.0 Mb/s");
        assert_eq!(items[0].tone, HealthTone::OnAir);
        assert!(
            items[0]
                .hover
                .starts_with("Streams: 1 of 1 live · 4.0 Mb/s muxed in total"),
            "{}",
            items[0].hover
        );
        // Target 2 joins the total once it has two samples.
        let third_message = status(
            3,
            vec![
                sample(1, StreamRealizedState::Live, 750_000),
                sample(2, StreamRealizedState::Live, 125_010),
            ],
        );
        let third = second + Duration::from_millis(500);
        tracker.observe(None, None, Some(&third_message), third);
        assert_eq!(tracker.total_bits_per_second(third), Some(6_000_000));
        // A restarted counter drops that target's rate.
        let fourth_message = status(
            4,
            vec![
                sample(1, StreamRealizedState::Live, 0),
                sample(2, StreamRealizedState::Live, 125_010),
            ],
        );
        let fourth = third + Duration::from_secs(1);
        tracker.observe(None, None, Some(&fourth_message), fourth);
        assert_eq!(tracker.total_bits_per_second(fourth), Some(0));
        // Samples that stop arriving make the rate unknown.
        assert_eq!(
            tracker.total_bits_per_second(fourth + RATE_STALE_AFTER),
            None
        );
        // Without a transport message the history is dropped.
        tracker.observe(None, None, None, fourth);
        assert_eq!(tracker, HealthTracker::default());
    }

    #[test]
    fn samples_too_close_together_keep_the_earlier_reference() {
        let start = Instant::now();
        let mut tracker = HealthTracker::default();
        let first = status(1, vec![sample(1, StreamRealizedState::Live, 0)]);
        tracker.observe(None, None, Some(&first), start);
        let second = status(2, vec![sample(1, StreamRealizedState::Live, 1_000)]);
        tracker.observe(None, None, Some(&second), start + Duration::from_millis(50));
        assert_eq!(tracker.total_bits_per_second(start), None);
        let third = status(3, vec![sample(1, StreamRealizedState::Live, 125_000)]);
        let later = start + Duration::from_secs(1);
        tracker.observe(None, None, Some(&third), later);
        assert_eq!(tracker.total_bits_per_second(later), Some(1_000_000));
    }

    #[test]
    fn health_strip_assembles_feed_meter_stream_and_disk_lamps() {
        let unavailable = MonitorTapStatus {
            status: crate::monitor_frames::FrameStatus {
                state: crate::monitor_frames::FrameState::Unavailable,
                origin: None,
                sequence: None,
                age_ms: None,
                complete: false,
            },
            width: 0,
            height: 0,
        };
        let monitors = [unavailable, unavailable];
        let now = Instant::now();
        let tracker = HealthTracker::default();
        let streams = [stream(1, true), stream(2, false)];
        let items = health_items(
            Locale::ENGLISH,
            HealthStripInputs {
                monitors: &monitors,
                streams: &streams,
                stream_status: None,
                source_sync: None,
                daemon_health: None,
                tracker: &tracker,
                now,
            },
            |_| String::new(),
        );
        let labels: Vec<_> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["NO PGM FEED", "NO PVW FEED", "NO METERS", "TX —"]);
        assert_eq!(items[0].tone, HealthTone::Idle);
        assert_eq!(items[2].tone, HealthTone::Idle);
        assert_eq!(items[3].tone, HealthTone::Pending);
        assert_eq!(
            items[3].hover,
            "Streams: 0 of 2 live · no recent transport samples to measure the rate · 0 A/V pairs dropped"
        );

        let mut live = sample(1, StreamRealizedState::Live, 0);
        live.dropped_pairs = 1_204;
        live.local = Some(fm_protocol::StreamLocalStatus {
            segments: 4,
            target_duration_ms: 2_000,
            free_bytes: 1_610_612_736,
        });
        let mut unknown = sample(2, StreamRealizedState::Stopped, 0);
        unknown.local = Some(fm_protocol::StreamLocalStatus {
            segments: 0,
            target_duration_ms: 0,
            free_bytes: 0,
        });
        let message = status(1, vec![live, unknown]);
        let items = health_items(
            Locale::ENGLISH,
            HealthStripInputs {
                monitors: &monitors,
                streams: &streams,
                stream_status: Some(&message),
                source_sync: None,
                daemon_health: None,
                tracker: &tracker,
                now,
            },
            |_| String::new(),
        );
        let labels: Vec<_> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "NO PGM FEED",
                "NO PVW FEED",
                "NO METERS",
                "TX —",
                "DROP 1,204",
                "HLS DISK 1.5 GB"
            ]
        );
        assert_eq!(items[3].tone, HealthTone::OnAir);
        assert_eq!(items[4].tone, HealthTone::Pending);
        assert_eq!(items[5].tone, HealthTone::Pending);
    }
    #[test]
    fn health_strip_appends_source_sync_and_daemon_health_lamps() {
        let unavailable = MonitorTapStatus {
            status: crate::monitor_frames::FrameStatus {
                state: crate::monitor_frames::FrameState::Unavailable,
                origin: None,
                sequence: None,
                age_ms: None,
                complete: false,
            },
            width: 0,
            height: 0,
        };
        let now = Instant::now();
        let tracker = HealthTracker::default();
        let source_sync = fm_protocol::SourceSyncStatusMessage {
            server: server(),
            sequence: 1,
            sources: vec![fm_protocol::SourceSyncSample {
                input: WireInputId::from_domain(fm_types::InputId::new(
                    NonZeroU128::new(2).unwrap(),
                )),
                kind: fm_protocol::SourceSyncKind::Capture,
                state: fm_protocol::SourceClockState::Running,
                input_rate_hz: 48_000,
                output_rate_hz: 48_000,
                drift_mppm: 12_300,
                correction_mppm: 0,
                buffer_us: 1_000,
                target_us: 2_000,
                resyncs: 0,
                underruns: 0,
                overruns: 0,
                picture_drops: 0,
                picture_repeats: 0,
                restarts: 0,
            }],
        };
        let daemon = DaemonHealth {
            uptime_ms: 5_000,
            cpu_permille: Some(124),
            ..DaemonHealth::default()
        };
        let items = health_items(
            Locale::ENGLISH,
            HealthStripInputs {
                monitors: &[unavailable, unavailable],
                streams: &[],
                stream_status: None,
                source_sync: Some(&source_sync),
                daemon_health: Some(&daemon),
                tracker: &tracker,
                now,
            },
            |_| "Camera".to_owned(),
        );
        let labels: Vec<_> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "NO PGM FEED",
                "NO PVW FEED",
                "NO METERS",
                "SYNC +12.3",
                "CPU 12%",
                "GPU —",
                "NO ALERTS"
            ]
        );
        assert_eq!(items[3].tone, HealthTone::Ready);
        assert_eq!(items[4].tone, HealthTone::Ready);
    }
}
