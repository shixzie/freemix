//! Native daemon scope monitor report scheduling (SW-010, Protocol 2.193).
//!
//! A native daemon analyses its newest Program or Preview readback, or a
//! monitoring input's newest source picture, at most once per persisted
//! cadence bucket and per monitor readback tick. Reports carry the native
//! frame origin, an independent strictly increasing sequence, and the
//! canonical bounded scope report grids.

use fm_daemon_render::monitor_tap;
use fm_protocol::{MonitorFrameOrigin, ScopeReportMessage, ServerIdentity};
use fm_types::ScopeMonitorSettings;
use fm_video::ImageFrame;

/// Schedules native scope reports over the daemon's readback ticks.
#[derive(Default)]
pub(crate) struct NativeScopeTracker {
    sequence: u64,
    tick: Option<u64>,
    emitted: Option<(ScopeMonitorSettings, u64)>,
}

impl NativeScopeTracker {
    /// Notes monitor readback tick `tick` and returns the cadence bucket to
    /// analyse for `settings` when this tick and bucket have not run yet.
    pub(crate) fn begin(
        &mut self,
        tick: u64,
        frame: u64,
        settings: ScopeMonitorSettings,
    ) -> Option<u64> {
        if !settings.is_valid() || self.tick == Some(tick) {
            return None;
        }
        self.tick = Some(tick);
        let cadence = u64::from(settings.cadence_frames.max(1));
        let bucket = frame / cadence;
        (self.emitted != Some((settings, bucket))).then_some(bucket)
    }

    /// Emits the report for a begun bucket, or records the bucket as
    /// unrenderable when `picture` is absent without consuming a sequence.
    pub(crate) fn finish(
        &mut self,
        server: &ServerIdentity,
        frame: u64,
        settings: ScopeMonitorSettings,
        bucket: u64,
        picture: Option<ImageFrame>,
    ) -> Option<ScopeReportMessage> {
        let key = (settings, bucket);
        if self.emitted == Some(key) {
            return None;
        }
        let Some(image) = picture else {
            self.emitted = Some(key);
            return None;
        };
        let sequence = self.sequence.checked_add(1)?;
        let report = monitor_tap::scope_report(
            server,
            sequence,
            frame,
            settings,
            MonitorFrameOrigin::Native,
            &image,
        )?;
        self.sequence = sequence;
        self.emitted = Some(key);
        Some(report)
    }

    /// Clears the readback tick while no peer wants scope reports, so a new
    /// demand is evaluated on the next tick even if its frame repeats.
    pub(crate) fn suspend(&mut self) {
        self.tick = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fm_protocol::{SCOPE_REPORT_PARADE_CELLS, SCOPE_REPORT_WAVEFORM_CELLS};
    use fm_types::ScopeMonitorSettings;

    fn server() -> ServerIdentity {
        ServerIdentity {
            engine_id: "engine-a".into(),
            project_id: "project-1".into(),
            state_epoch: 1,
            log_id: "log-a".into(),
        }
    }

    fn settings(tokens: &str) -> ScopeMonitorSettings {
        ScopeMonitorSettings::from_tokens(tokens).unwrap()
    }

    fn picture() -> ImageFrame {
        ImageFrame::new(
            2,
            2,
            8,
            vec![
                200, 10, 10, 255, 10, 200, 10, 255, 10, 10, 200, 255, 255, 255, 255, 255,
            ],
        )
        .unwrap()
    }

    #[test]
    fn native_reports_follow_cadence_ticks_and_sequence() {
        let mut tracker = NativeScopeTracker::default();
        let server = server();
        let first = settings("program;waveform,parade;vertical:5000:5000;2");
        let bucket = tracker.begin(1, 0, first).unwrap();
        assert_eq!(bucket, 0);
        // The same readback tick is never analysed twice.
        assert!(tracker.begin(1, 0, first).is_none());
        let report = tracker
            .finish(&server, 0, first, bucket, Some(picture()))
            .unwrap();
        assert_eq!(report.sequence, 1);
        assert_eq!(report.frame, 0);
        assert_eq!(report.origin, MonitorFrameOrigin::Native);
        assert_eq!(report.settings, first);
        assert_eq!(
            report.waveform.as_ref().map(Vec::len),
            Some(SCOPE_REPORT_WAVEFORM_CELLS)
        );
        assert_eq!(
            report.parade.as_ref().map(Vec::len),
            Some(SCOPE_REPORT_PARADE_CELLS)
        );
        assert!(report.vectorscope.is_none());
        assert!(report.histogram.is_none());
        report.validate().unwrap();

        // The next tick inside cadence bucket 0 is skipped, the next bucket
        // emits sequence 2.
        assert!(tracker.begin(2, 1, first).is_none());
        let bucket = tracker.begin(3, 2, first).unwrap();
        assert_eq!(bucket, 1);
        let second = tracker
            .finish(&server, 2, first, bucket, Some(picture()))
            .unwrap();
        assert_eq!(second.sequence, 2);
        assert_eq!(second.frame, 2);

        // A settings change emits on the next tick even in the same bucket.
        let other = settings("preview;histogram;-;1");
        let bucket = tracker.begin(4, 2, other).unwrap();
        let third = tracker
            .finish(&server, 2, other, bucket, Some(picture()))
            .unwrap();
        assert_eq!(third.sequence, 3);
        assert_eq!(third.settings, other);
        assert!(third.waveform.is_none());
        assert!(third.histogram.is_some());

        // An unrenderable picture skips its bucket without a sequence gap.
        let bucket = tracker.begin(5, 3, other).unwrap();
        assert!(tracker.finish(&server, 3, other, bucket, None).is_none());
        assert!(tracker.begin(6, 3, other).is_none());

        // Suspending a demand re-evaluates on the next tick.
        tracker.suspend();
        let next = settings("program;-;-;1");
        assert!(tracker.begin(5, 4, next).is_some());
        let bucket = tracker.begin(7, 4, next).unwrap();
        let fourth = tracker
            .finish(&server, 4, next, bucket, Some(picture()))
            .unwrap();
        assert_eq!(fourth.sequence, 4);
    }
}
