//! Pure production-clock window state and presentation helpers (SW-013).
//!
//! The Production clocks window polls twice a second, keeps one value draft
//! per clock name in whole seconds, and words each clock's kind and state.
//! This module owns that toolkit-free state and wording so any shell can run
//! identical timer controls.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use fm_protocol::{ProductionClockKind, ProductionClockState};

use crate::health_presentation::HealthTone;
use crate::i18n::{Arg, Locale, Msg};

/// How often the open Production clocks window asks for fresh readings.
pub const CLOCKS_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
/// The largest whole-second value the Set, Adjust, and Preset fields take.
/// It stays far inside the nanosecond range (`i64::MAX` is about 292 years).
pub const MAX_CLOCK_DRAFT_SECONDS: i64 = 86_400;

/// The window's own state: whether it is open, when readings were last
/// asked for, and one value draft per clock.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClocksWindow {
    pub open: bool,
    /// When the window last asked for readings; `None` asks on the next
    /// frame, so opening or reopening always fetches.
    last_refresh: Option<Instant>,
    /// The seconds Set, Adjust, and Preset use, per clock name.
    drafts: BTreeMap<String, i64>,
}

impl ClocksWindow {
    /// Whether the open window should ask for fresh readings at `now`, and
    /// records that it did.
    pub fn should_refresh(&mut self, now: Instant) -> bool {
        if self
            .last_refresh
            .is_none_or(|at| now.saturating_duration_since(at) >= CLOCKS_REFRESH_INTERVAL)
        {
            self.last_refresh = Some(now);
            true
        } else {
            false
        }
    }

    /// Records an explicit Refresh request at `now`.
    pub fn mark_refreshed(&mut self, now: Instant) {
        self.last_refresh = Some(now);
    }

    /// Closes the window so the next opening fetches at once.
    pub fn close(&mut self) {
        self.open = false;
        self.last_refresh = None;
    }

    /// The whole-second draft for `clock`, creating it at zero.
    pub fn draft_mut(&mut self, clock: &str) -> &mut i64 {
        self.drafts.entry(clock.to_owned()).or_insert(0)
    }

    /// The whole-second draft for `clock`, if the operator has edited it.
    #[must_use]
    pub fn draft_seconds(&self, clock: &str) -> Option<i64> {
        self.drafts.get(clock).copied()
    }
}

/// Converts a whole-second draft to nanoseconds, saturating at the limits.
#[must_use]
pub const fn draft_nanos(seconds: i64) -> i64 {
    seconds.saturating_mul(1_000_000_000)
}

/// The operator-facing name of a production clock kind.
#[must_use]
pub const fn clock_kind_label(kind: ProductionClockKind) -> Msg {
    match kind {
        ProductionClockKind::Timer => Msg::ClocksKindTimer,
        ProductionClockKind::TimeOfDay => Msg::ClocksKindTimeOfDay,
        ProductionClockKind::MediaRemaining => Msg::ClocksKindMediaRemaining,
        ProductionClockKind::Stream => Msg::ClocksKindStream,
        ProductionClockKind::Recording => Msg::ClocksKindRecording,
        ProductionClockKind::Replay => Msg::ClocksKindReplay,
        ProductionClockKind::MultiCorder => Msg::ClocksKindMultiCorder,
        ProductionClockKind::External => Msg::ClocksKindExternal,
    }
}

/// The operator-facing name of a production clock state.
#[must_use]
pub const fn clock_state_label(state: ProductionClockState) -> Msg {
    match state {
        ProductionClockState::Idle => Msg::ClocksStateIdle,
        ProductionClockState::Running => Msg::ClocksStateRunning,
        ProductionClockState::Paused => Msg::ClocksStatePaused,
        ProductionClockState::Expired => Msg::ClocksStateExpired,
        ProductionClockState::Stopped => Msg::ClocksStateStopped,
        ProductionClockState::Live => Msg::ClocksStateLive,
        ProductionClockState::Unavailable => Msg::ClocksStateUnavailable,
    }
}

/// The tone of a production clock state chip.
#[must_use]
pub const fn clock_state_tone(state: ProductionClockState) -> HealthTone {
    match state {
        ProductionClockState::Running => HealthTone::Ready,
        ProductionClockState::Live => HealthTone::OnAir,
        ProductionClockState::Expired | ProductionClockState::Unavailable => HealthTone::Fault,
        ProductionClockState::Idle
        | ProductionClockState::Paused
        | ProductionClockState::Stopped => HealthTone::Idle,
    }
}

/// Formats seconds since the Unix epoch as the UTC wall clock in the
/// locale's hour cycle (`HH:MM:SS` on the default 24-hour clock).
#[must_use]
pub fn format_utc_clock(locale: Locale, seconds_since_epoch: u64) -> String {
    locale.time_of_day(seconds_since_epoch)
}

/// The clock tooltip: what the clock shows and today's UTC date.
#[must_use]
pub fn utc_clock_hover(locale: Locale, seconds_since_epoch: u64) -> String {
    let days = i64::try_from(seconds_since_epoch / 86_400).unwrap_or(i64::MAX);
    locale.format(Msg::ClockHover, &[("date", Arg::Str(&locale.date(days)))])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Language, Locale};

    #[test]
    fn window_refreshes_on_open_and_then_once_per_interval() {
        let mut window = ClocksWindow::default();
        assert!(!window.open);
        let start = Instant::now();
        assert!(window.should_refresh(start));
        assert!(!window.should_refresh(start + Duration::from_millis(999)));
        assert!(window.should_refresh(start + CLOCKS_REFRESH_INTERVAL));
        window.open = true;
        window.mark_refreshed(start);
        window.close();
        assert!(!window.open);
        assert!(window.should_refresh(start));
    }

    #[test]
    fn drafts_are_per_clock_and_convert_to_nanos() {
        let mut window = ClocksWindow::default();
        assert_eq!(window.draft_seconds("Show"), None);
        *window.draft_mut("Show") = 4;
        assert_eq!(window.draft_seconds("Show"), Some(4));
        assert_eq!(window.draft_seconds("Other"), None);
        *window.draft_mut("Other") = -2;
        assert_eq!(window.draft_seconds("Show"), Some(4));
        assert_eq!(draft_nanos(4), 4_000_000_000);
        assert_eq!(draft_nanos(-2), -2_000_000_000);
        assert_eq!(draft_nanos(i64::MAX), i64::MAX);
    }

    #[test]
    fn clock_labels_and_tones_cover_every_kind_and_state() {
        let en = Locale::new(Language::English);
        assert_eq!(
            en.text(clock_kind_label(ProductionClockKind::Timer)),
            "Timer"
        );
        assert_eq!(
            en.text(clock_kind_label(ProductionClockKind::MultiCorder)),
            "MultiCorder"
        );
        assert_eq!(
            en.text(clock_state_label(ProductionClockState::Running)),
            "Running"
        );
        assert_eq!(
            clock_state_tone(ProductionClockState::Running),
            HealthTone::Ready
        );
        assert_eq!(
            clock_state_tone(ProductionClockState::Live),
            HealthTone::OnAir
        );
        assert_eq!(
            clock_state_tone(ProductionClockState::Expired),
            HealthTone::Fault
        );
        assert_eq!(
            clock_state_tone(ProductionClockState::Paused),
            HealthTone::Idle
        );
    }

    #[test]
    fn utc_clock_and_hover_word_the_clock_in_the_locale() {
        assert_eq!(format_utc_clock(Locale::ENGLISH, 0), "00:00:00");
        assert_eq!(format_utc_clock(Locale::ENGLISH, 86_399), "23:59:59");
        assert_eq!(
            format_utc_clock(Locale::ENGLISH, 86_400 + 3_661),
            "01:01:01"
        );
        let twelve = Locale::ENGLISH.with_hour_cycle(crate::i18n::HourCycle::H12);
        assert_eq!(format_utc_clock(twelve, 13 * 3_600 + 5), "1:00:05\u{a0}PM");
        let spanish = Locale::new(crate::i18n::Language::Spanish);
        // 2026-10-14T12:00:00Z
        let now = 1_791_979_200;
        assert_eq!(
            utc_clock_hover(Locale::ENGLISH, now),
            "Wall clock (UTC) · Oct 14, 2026"
        );
        assert_eq!(
            utc_clock_hover(spanish, now),
            "Reloj de pared (UTC) · 14 oct 2026"
        );
    }
}
