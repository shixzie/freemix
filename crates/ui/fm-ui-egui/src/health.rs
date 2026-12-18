//! The status bar's health strip: Program feed age, audio meter freshness,
//! stream throughput and drops, and local HLS disk space.
//!
//! Everything is derived from state the console already receives: the
//! Program monitor frame and when it arrived, the audio meter message
//! sequence, and the latest stream transport samples. Stream throughput is
//! measured here from the growth of each target's muxed byte counter between
//! transport samples; the protocol itself reports no bitrate, latency, or
//! recorder disk space, so the strip shows none.

use std::time::Instant;

use fm_protocol::MonitorTap;
use fm_ui_model::health_strip::{disk_item, feed_item, meters_item, stream_items};

use crate::StudioUiState;
use crate::l10n::Locale;
use crate::monitors::MonitorTapStatus;
use crate::theme::Tone;

/// Arrival times the strip needs across frames.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct HealthTracker(fm_ui_model::health_strip::HealthTracker);

impl HealthTracker {
    /// Records this frame's meter, daemon-health and stream messages observed
    /// at `now`.
    pub(crate) fn observe(&mut self, state: &StudioUiState, now: Instant) {
        self.0.observe(
            state.audio_meters.as_ref().map(|meters| meters.sequence),
            state.health.as_ref().map(|health| health.sequence),
            state.stream_status.as_ref(),
            now,
        );
    }
}

/// One status lamp of the strip.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct HealthItem {
    pub(crate) label: String,
    pub(crate) tone: Tone,
    pub(crate) hover: String,
}

impl From<fm_ui_model::health_presentation::HealthItem> for HealthItem {
    fn from(item: fm_ui_model::health_presentation::HealthItem) -> Self {
        Self {
            label: item.label,
            tone: item.tone.into(),
            hover: item.hover,
        }
    }
}

/// The strip's lamps in reading order. Stream and disk lamps appear only
/// when the show has stream targets or a local HLS output reports space,
/// and the live source clock lamp only while the daemon reports a live
/// source (AU-004).
#[cfg(test)]
pub(crate) fn health_items(
    l: Locale,
    state: &StudioUiState,
    tracker: &HealthTracker,
    now: Instant,
) -> Vec<HealthItem> {
    let monitors = crate::monitors::state_statuses(state, now);
    health_items_with_monitors(l, state, tracker, now, &monitors)
}

pub(crate) fn health_items_with_monitors(
    l: Locale,
    state: &StudioUiState,
    tracker: &HealthTracker,
    now: Instant,
    monitors: &[MonitorTapStatus; 2],
) -> Vec<HealthItem> {
    let mut items = vec![
        HealthItem::from(feed_item(
            l,
            monitors[MonitorTap::Program.index()],
            MonitorTap::Program,
        )),
        HealthItem::from(feed_item(
            l,
            monitors[MonitorTap::Preview.index()],
            MonitorTap::Preview,
        )),
        HealthItem::from(meters_item(l, &tracker.0, now)),
    ];
    if !state.streams.is_empty() {
        items.extend(
            stream_items(
                l,
                &state.streams,
                state.stream_status.as_ref(),
                &tracker.0,
                now,
            )
            .into_iter()
            .map(HealthItem::from),
        );
    }
    if let Some(item) = disk_item(l, state.stream_status.as_ref()) {
        items.push(HealthItem::from(item));
    }
    if let Some(item) = crate::source_sync_ui::health_item(l, state) {
        items.push(item);
    }
    // The daemon's CPU, GPU, and alert lamp (RC-015).
    let health_age = tracker
        .0
        .daemon_health_at()
        .map(|at| now.saturating_duration_since(at));
    items.extend(crate::daemon_health_ui::health_items(l, state, health_age));
    items
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use std::sync::Arc;
    use std::time::Duration;

    use fm_protocol::{
        AudioMetersMessage, MonitorFrameOrigin, MonitorImage, ServerIdentity, StreamLocalStatus,
        StreamRealizedState, StreamStatusMessage, StreamStatusSample, WireInputId,
        WireStreamTargetId,
    };
    use fm_ui_model::i18n::Language;

    use super::*;
    use crate::StudioConnectionStatus;

    fn server() -> ServerIdentity {
        ServerIdentity {
            engine_id: "e".to_owned(),
            project_id: "1".to_owned(),
            state_epoch: 1,
            log_id: "l".to_owned(),
        }
    }

    fn target(id: u128) -> WireStreamTargetId {
        WireStreamTargetId::new(NonZeroU128::new(id).unwrap())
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

    fn stream(id: u128, desired_running: bool) -> fm_ui_model::StreamStatus {
        fm_ui_model::StreamStatus {
            target: NonZeroU128::new(id).unwrap(),
            name: format!("Stream {id}"),
            desired_running,
            realized: StreamRealizedState::Stopped,
            detail: None,
        }
    }

    #[test]
    fn idle_console_shows_feed_and_meter_lamps_unlit() {
        let state = StudioUiState::new(StudioConnectionStatus::Ready);
        let now = Instant::now();
        let items = health_items(Locale::ENGLISH, &state, &HealthTracker::default(), now);
        let labels: Vec<_> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["NO PGM FEED", "NO PVW FEED", "NO METERS"]);
        assert!(items.iter().all(|item| item.tone == Tone::Idle));
    }

    #[test]
    fn feed_and_meters_turn_amber_when_they_stop_arriving() {
        let start = Instant::now();
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
        state.monitor_images[MonitorTap::Program.index()] = Some((
            MonitorImage {
                tap: MonitorTap::Program,
                sequence: 1,
                frame: 1,
                input: WireInputId::new(NonZeroU128::new(1).unwrap()),
                origin: MonitorFrameOrigin::Simulated,
                width: 640,
                height: 360,
                rgba: Arc::from(vec![0_u8; 640 * 360 * 4]),
            },
            start,
        ));
        state.audio_meters = Some(AudioMetersMessage {
            aux: Vec::new(),
            server: server(),
            sequence: 9,
            frame: 0,
            start_sample: 0,
            end_sample: 0,
            master: Vec::new(),
            inputs: Vec::new(),
            monitor: None,
            dynamics: Vec::new(),
            loudness: Vec::new(),
        });
        let mut tracker = HealthTracker::default();
        tracker.observe(&state, start);
        let fresh = health_items(Locale::ENGLISH, &state, &tracker, start);
        assert_eq!(fresh[0].label, "PGM FEED");
        assert_eq!(fresh[0].tone, Tone::Ready);
        assert!(fresh[0].hover.contains("640×360"), "{}", fresh[0].hover);
        assert_eq!(fresh[2].label, "METERS");
        assert_eq!(fresh[2].tone, Tone::Ready);
        let later = start + Duration::from_millis(2_300);
        tracker.observe(&state, later);
        let lapsed = health_items(Locale::ENGLISH, &state, &tracker, later);
        assert_eq!(lapsed[0].label, "PGM FEED 2.3 s");
        assert_eq!(lapsed[0].tone, Tone::Pending);
        assert_eq!(lapsed[2].label, "METERS STALE");
        assert_eq!(lapsed[2].tone, Tone::Pending);
        let spanish = health_items(Locale::new(Language::Spanish), &state, &tracker, later);
        assert_eq!(spanish[0].label, "SEÑAL PGM 2,3 s");
        assert_eq!(spanish[2].label, "MEDIDORES OBSOLETOS");
    }

    #[test]
    fn preview_feed_lamp_follows_the_preview_tap_alone() {
        let start = Instant::now();
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
        state.monitor_images[MonitorTap::Preview.index()] = Some((
            MonitorImage {
                tap: MonitorTap::Preview,
                sequence: 1,
                frame: 1,
                input: WireInputId::new(NonZeroU128::new(2).unwrap()),
                origin: MonitorFrameOrigin::Native,
                width: 480,
                height: 270,
                rgba: Arc::from(vec![0_u8; 480 * 270 * 4]),
            },
            start,
        ));
        let tracker = HealthTracker::default();
        let fresh = health_items(Locale::ENGLISH, &state, &tracker, start);
        assert_eq!(fresh[0].label, "NO PGM FEED");
        assert_eq!(fresh[0].tone, Tone::Idle);
        assert_eq!(fresh[1].label, "PVW FEED");
        assert_eq!(fresh[1].tone, Tone::Ready);
        assert!(
            fresh[1].hover.starts_with("Preview monitor: 480×270"),
            "{}",
            fresh[1].hover
        );
        let later = start + Duration::from_millis(1_500);
        let lapsed = health_items(Locale::ENGLISH, &state, &tracker, later);
        assert_eq!(lapsed[1].label, "PVW FEED 1.5 s");
        assert_eq!(lapsed[1].tone, Tone::Pending);
        let spanish = health_items(Locale::new(Language::Spanish), &state, &tracker, later);
        assert_eq!(spanish[1].label, "SEÑAL PVW 1,5 s");
    }

    #[test]
    fn stream_lamps_report_live_drops_and_low_disk() {
        let now = Instant::now();
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
        state.streams = vec![stream(1, true), stream(2, false)];
        let tracker = HealthTracker::default();
        // Desired but not yet live, no samples: amber with an unknown rate.
        let items = health_items(Locale::ENGLISH, &state, &tracker, now);
        assert_eq!(items[3].label, "TX —");
        assert_eq!(items[3].tone, Tone::Pending);
        assert_eq!(
            items[3].hover,
            "Streams: 0 of 2 live · no recent transport samples to measure the rate · 0 A/V pairs dropped"
        );
        assert_eq!(items.len(), 4);

        let mut live = sample(1, StreamRealizedState::Live, 0);
        live.dropped_pairs = 1_204;
        live.local = Some(StreamLocalStatus {
            segments: 4,
            target_duration_ms: 2_000,
            free_bytes: 1_610_612_736,
        });
        let mut unknown_disk = sample(2, StreamRealizedState::Stopped, 0);
        unknown_disk.local = Some(StreamLocalStatus {
            segments: 0,
            target_duration_ms: 0,
            free_bytes: 0,
        });
        state.stream_status = Some(status(1, vec![live, unknown_disk]));
        let items = health_items(Locale::ENGLISH, &state, &tracker, now);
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
        assert_eq!(items[3].tone, Tone::OnAir);
        assert_eq!(items[4].tone, Tone::Pending);
        // 1.5 GB is below the 2 GB warning but above the critical floor.
        assert_eq!(items[5].tone, Tone::Pending);
    }
}
