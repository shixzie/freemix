//! Toolkit-free health and source-sync presentation helpers.
//!
//! The status bar's health strip and the mixer's `SYNC` keys show facts
//! derived from `health_status` (RC-015) and `source_sync_status` (AU-004).
//! The wording, severity mapping, and hover text live here so any shell can
//! render identical labels; the egui shell only paints them.

use std::time::Duration;

use fm_protocol::{
    DaemonHealth, HealthAlert, HealthAlertRule, HealthNotification, HealthNotificationKind,
    HealthSeverity, SourceClockState, SourceSyncKind, SourceSyncSample, SourceSyncStatusMessage,
    WireInputId,
};

use crate::i18n::{Arg, Locale, Msg};

/// Utilization at or above this permille reads amber.
const BUSY_PERMILLE: u16 = 750;

/// The daemon samples its health every second; a report older than this
/// reads stale.
pub const HEALTH_STALE_AFTER: Duration = Duration::from_secs(5);

/// The presentation severity of a health lamp or sync badge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HealthTone {
    Idle,
    Ready,
    OnAir,
    Pending,
    Fault,
}

impl HealthTone {
    /// Whether the lamp is lit (filled) rather than an unlit outline.
    #[must_use]
    pub const fn lit(self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// One status lamp of the health strip.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HealthItem {
    pub label: String,
    pub tone: HealthTone,
    pub hover: String,
}

/// The daemon's CPU, GPU, and alert lamps, when the daemon reports its
/// health; `age` is how long ago the latest report arrived.
#[must_use]
pub fn daemon_health_items(
    l: Locale,
    health: Option<&DaemonHealth>,
    age: Option<Duration>,
) -> Vec<HealthItem> {
    let Some(health) = health else {
        return Vec::new();
    };
    if let Some(age) = age.filter(|age| *age > HEALTH_STALE_AFTER) {
        let hover = l.format(
            Msg::HealthDaemonStaleHover,
            &[(
                "age",
                Arg::Str(&l.seconds_tenths(u64::try_from(age.as_millis()).unwrap_or(u64::MAX))),
            )],
        );
        return [
            Msg::HealthCpuStale,
            Msg::HealthGpuStale,
            Msg::HealthAlertsStale,
        ]
        .into_iter()
        .map(|label| HealthItem {
            label: l.text(label).to_owned(),
            tone: HealthTone::Pending,
            hover: hover.clone(),
        })
        .collect();
    }
    vec![
        utilization_item(l, health, Utilization::Cpu),
        utilization_item(l, health, Utilization::Gpu),
        alerts_item(l, health),
    ]
}

#[derive(Clone, Copy)]
enum Utilization {
    Cpu,
    Gpu,
}

/// One utilization lamp: unlit while unavailable, green when idle enough,
/// amber from 75%, red while its saturation alert fires.
fn utilization_item(l: Locale, health: &DaemonHealth, which: Utilization) -> HealthItem {
    let (permille, label, none, hover, none_hover, rule) = match which {
        Utilization::Cpu => (
            health.cpu_permille,
            Msg::HealthCpu,
            Msg::HealthCpuUnavailable,
            Msg::HealthCpuHover,
            Msg::HealthCpuUnavailableHover,
            HealthAlertRule::CpuSaturated,
        ),
        Utilization::Gpu => (
            health.gpu_permille,
            Msg::HealthGpu,
            Msg::HealthGpuUnavailable,
            Msg::HealthGpuHover,
            Msg::HealthGpuUnavailableHover,
            HealthAlertRule::GpuSaturated,
        ),
    };
    let Some(permille) = permille else {
        return HealthItem {
            label: l.text(none).to_owned(),
            tone: HealthTone::Idle,
            hover: l.text(none_hover).to_owned(),
        };
    };
    let value = l.percent(i64::from(permille.saturating_add(5) / 10));
    HealthItem {
        label: l.format(label, &[("value", Arg::Str(&value))]),
        tone: if health.alert(rule).is_some() {
            HealthTone::Fault
        } else if permille >= BUSY_PERMILLE {
            HealthTone::Pending
        } else {
            HealthTone::Ready
        },
        hover: l.format(hover, &[("value", Arg::Str(&value))]),
    }
}

/// The operator-facing name of an alert rule.
#[must_use]
pub const fn rule_word(rule: HealthAlertRule) -> Msg {
    match rule {
        HealthAlertRule::CpuSaturated => Msg::AlertRuleCpuSaturated,
        HealthAlertRule::DiskLow => Msg::AlertRuleDiskLow,
        HealthAlertRule::FrameLate => Msg::AlertRuleFrameLate,
        HealthAlertRule::FramesDropped => Msg::AlertRuleFramesDropped,
        HealthAlertRule::GpuSaturated => Msg::AlertRuleGpuSaturated,
        HealthAlertRule::OutputFailed => Msg::AlertRuleOutputFailed,
        HealthAlertRule::EncoderSaturated => Msg::AlertRuleEncoderSaturated,
        HealthAlertRule::StreamReconnecting => Msg::AlertRuleStreamReconnecting,
        HealthAlertRule::SyncDegraded => Msg::AlertRuleSyncDegraded,
    }
}

const fn severity_word(severity: HealthSeverity) -> Msg {
    match severity {
        HealthSeverity::Info => Msg::AlertSeverityInfo,
        HealthSeverity::Warning => Msg::AlertSeverityWarning,
        HealthSeverity::Critical => Msg::AlertSeverityCritical,
    }
}

const fn kind_word(kind: HealthNotificationKind) -> Msg {
    match kind {
        HealthNotificationKind::Firing => Msg::AlertKindFiring,
        HealthNotificationKind::Resolved => Msg::AlertKindResolved,
        HealthNotificationKind::Reminder => Msg::AlertKindReminder,
    }
}

/// `CPU saturated (warning) for 12.0 s`.
#[must_use]
pub fn alert_text(l: Locale, health: &DaemonHealth, alert: &HealthAlert) -> String {
    l.format(
        Msg::AlertLine,
        &[
            ("rule", Arg::Str(l.text(rule_word(alert.rule)))),
            ("severity", Arg::Str(l.text(severity_word(alert.severity)))),
            (
                "age",
                Arg::Str(&l.seconds_tenths(health.uptime_ms.saturating_sub(alert.since_ms))),
            ),
        ],
    )
}

/// `Last: output failed cleared 3.0 s ago`.
fn notification_text(
    l: Locale,
    health: &DaemonHealth,
    notification: &HealthNotification,
) -> String {
    l.format(
        Msg::AlertLastNotification,
        &[
            ("rule", Arg::Str(l.text(rule_word(notification.rule)))),
            ("kind", Arg::Str(l.text(kind_word(notification.kind)))),
            (
                "age",
                Arg::Str(&l.seconds_tenths(health.uptime_ms.saturating_sub(notification.at_ms))),
            ),
        ],
    )
}

/// Green `NO ALERTS`, or `N ALERTS` amber for warnings and red once any is
/// critical; the help names each firing alert on one line and the most
/// recent notification on the next.
fn alerts_item(l: Locale, health: &DaemonHealth) -> HealthItem {
    let mut hover = if health.alerts.is_empty() {
        l.text(Msg::HealthAlertsNoneHover).to_owned()
    } else {
        let firing: Vec<_> = health
            .alerts
            .iter()
            .map(|alert| alert_text(l, health, alert))
            .collect();
        format!("{}\n{}", l.text(Msg::HealthAlertsHover), firing.join(" · "))
    };
    if let Some(last) = health.notifications.last() {
        hover.push('\n');
        hover.push_str(&notification_text(l, health, last));
    }
    let count = u64::try_from(health.alerts.len()).unwrap_or(u64::MAX);
    HealthItem {
        label: if count == 0 {
            l.text(Msg::HealthAlertsNone).to_owned()
        } else {
            l.format(Msg::HealthAlerts, &[("count", Arg::Count(count))])
        },
        tone: match health.worst_severity() {
            None => HealthTone::Ready,
            Some(HealthSeverity::Critical) => HealthTone::Fault,
            Some(HealthSeverity::Warning | HealthSeverity::Info) => HealthTone::Pending,
        },
        hover,
    }
}

// ---------------------------------------------------------------------------
// Live source clock drift correction (AU-004)
// ---------------------------------------------------------------------------

/// The latest sample of `input`'s loop, if the daemon reports one.
#[must_use]
pub fn source_sync_sample(
    status: Option<&SourceSyncStatusMessage>,
    input: WireInputId,
) -> Option<&SourceSyncSample> {
    status?.sources.iter().find(|sample| sample.input == input)
}

/// Green while running clean; amber while priming or recovering, or once
/// the source has had a resync, underrun, or overrun.
#[must_use]
pub const fn source_sync_tone(sample: &SourceSyncSample) -> HealthTone {
    match sample.state {
        SourceClockState::Running if sample.faults() == 0 => HealthTone::Ready,
        _ => HealthTone::Pending,
    }
}

const fn sync_kind_word(kind: SourceSyncKind) -> Msg {
    match kind {
        SourceSyncKind::Capture => Msg::SyncKindCapture,
        SourceSyncKind::Stream => Msg::SyncKindStream,
        SourceSyncKind::SystemAudio => Msg::SyncKindSystemAudio,
        SourceSyncKind::ScreenCapture => Msg::SyncKindScreenCapture,
    }
}

const fn state_word(state: SourceClockState) -> Msg {
    match state {
        SourceClockState::Priming => Msg::SyncStatePriming,
        SourceClockState::Running => Msg::SyncStateRunning,
        SourceClockState::Recovering => Msg::SyncStateRecovering,
    }
}

/// A signed ppm value with one decimal: `+12.3`.
#[must_use]
pub fn sync_ppm(l: Locale, value: f64) -> String {
    l.signed_decimal(value, 1)
}

/// The resampling ratio with six decimals: `0.918762`.
#[must_use]
pub fn sync_ratio(l: Locale, sample: &SourceSyncSample) -> String {
    l.decimal(sample.resampling_ratio(), 6)
}

fn sync_milliseconds(l: Locale, value: f64) -> String {
    l.decimal(value, 1)
}

/// The badge text: `SYNC +12.3`.
#[must_use]
pub fn sync_badge_text(l: Locale, sample: &SourceSyncSample) -> String {
    l.format(
        Msg::HealthSync,
        &[("drift", Arg::Str(&sync_ppm(l, sample.drift_ppm())))],
    )
}

/// One line per detail: drift and correction, ratio, buffer, recoveries,
/// and pictures.
#[must_use]
pub fn sync_detail_lines(l: Locale, sample: &SourceSyncSample) -> [String; 5] {
    [
        l.format(
            Msg::SyncDetailDrift,
            &[
                ("drift", Arg::Str(&sync_ppm(l, sample.drift_ppm()))),
                (
                    "correction",
                    Arg::Str(&sync_ppm(l, sample.correction_ppm())),
                ),
            ],
        ),
        l.format(
            Msg::SyncDetailRatio,
            &[
                ("ratio", Arg::Str(&sync_ratio(l, sample))),
                ("input", Arg::Count(u64::from(sample.input_rate_hz))),
                ("output", Arg::Count(u64::from(sample.output_rate_hz))),
            ],
        ),
        l.format(
            Msg::SyncDetailBuffer,
            &[
                (
                    "buffer",
                    Arg::Str(&sync_milliseconds(l, sample.buffer_ms())),
                ),
                (
                    "target",
                    Arg::Str(&sync_milliseconds(l, sample.target_ms())),
                ),
            ],
        ),
        l.format(
            Msg::SyncDetailFaults,
            &[
                ("resyncs", Arg::Count(sample.resyncs)),
                ("underruns", Arg::Count(sample.underruns)),
                ("overruns", Arg::Count(sample.overruns)),
            ],
        ),
        l.format(
            Msg::SyncDetailPictures,
            &[
                ("drops", Arg::Count(sample.picture_drops)),
                ("repeats", Arg::Count(sample.picture_repeats)),
                ("restarts", Arg::Count(sample.restarts)),
            ],
        ),
    ]
}

/// The badge's help: what the loop is, for which source, and the click.
#[must_use]
pub fn sync_badge_hover(l: Locale, sample: &SourceSyncSample, name: &str) -> String {
    l.format(
        Msg::SyncBadgeHover,
        &[
            ("name", Arg::Str(name)),
            ("kind", Arg::Str(l.text(sync_kind_word(sample.kind)))),
            ("state", Arg::Str(l.text(state_word(sample.state)))),
        ],
    )
}

/// One source's summary line.
#[must_use]
pub fn sync_source_line(l: Locale, sample: &SourceSyncSample, name: &str) -> String {
    l.format(
        Msg::SyncSourceLine,
        &[
            ("name", Arg::Str(name)),
            ("drift", Arg::Str(&sync_ppm(l, sample.drift_ppm()))),
            (
                "correction",
                Arg::Str(&sync_ppm(l, sample.correction_ppm())),
            ),
            ("ratio", Arg::Str(&sync_ratio(l, sample))),
            (
                "buffer",
                Arg::Str(&sync_milliseconds(l, sample.buffer_ms())),
            ),
            (
                "target",
                Arg::Str(&sync_milliseconds(l, sample.target_ms())),
            ),
        ],
    )
}

/// The health strip's `SYNC` lamp, when the daemon reports any live source.
/// It names the largest drift, or the fault count once there is one; its
/// help adds the source with the largest drift.
#[must_use]
pub fn source_sync_health_item(
    l: Locale,
    sources: &[SourceSyncSample],
    name_of: impl Fn(WireInputId) -> String,
) -> Option<HealthItem> {
    let worst = sources
        .iter()
        .max_by_key(|sample| sample.drift_mppm.unsigned_abs())?;
    let faults = sources
        .iter()
        .map(SourceSyncSample::faults)
        .fold(0, u64::saturating_add);
    let drift = sync_ppm(l, worst.drift_ppm());
    let tone = if sources
        .iter()
        .all(|sample| source_sync_tone(sample) == HealthTone::Ready)
    {
        HealthTone::Ready
    } else {
        HealthTone::Pending
    };
    let label = if faults > 0 {
        l.format(Msg::HealthSyncFaults, &[("count", Arg::Count(faults))])
    } else {
        l.format(Msg::HealthSync, &[("drift", Arg::Str(&drift))])
    };
    let summary = l.format(
        Msg::HealthSyncHover,
        &[
            ("sources", Arg::from(sources.len())),
            ("drift", Arg::Str(&drift)),
            ("faults", Arg::Count(faults)),
        ],
    );
    let worst_line = sync_source_line(l, worst, &name_of(worst.input));
    Some(HealthItem {
        label,
        tone,
        hover: format!("{summary}\n{worst_line}"),
    })
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{
        HealthAlertRule, HealthNotification, HealthNotificationKind, HealthSeverity,
        ServerIdentity, SourceClockState, SourceSyncKind, SourceSyncSample,
        SourceSyncStatusMessage, WireInputId,
    };

    use super::*;
    use crate::i18n::Language;

    #[test]
    fn no_health_adds_no_lamp() {
        let l = Locale::new(Language::English);
        assert_eq!(daemon_health_items(l, None, None), []);
    }

    #[test]
    fn quiet_daemon_reads_green_with_unavailable_gpu() {
        let l = Locale::new(Language::English);
        let health = DaemonHealth {
            uptime_ms: 5_000,
            cpu_permille: Some(124),
            ..DaemonHealth::default()
        };
        let items = daemon_health_items(l, Some(&health), None);
        let labels: Vec<_> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["CPU 12%", "GPU —", "NO ALERTS"]);
        assert_eq!(items[0].tone, HealthTone::Ready);
        assert_eq!(items[1].tone, HealthTone::Idle);
        assert_eq!(items[2].tone, HealthTone::Ready);
        assert!(items.iter().all(|item| !item.hover.is_empty()));
    }

    #[test]
    fn every_lamp_explains_itself_in_spanish() {
        let health = DaemonHealth {
            uptime_ms: 5_000,
            cpu_permille: Some(400),
            gpu_permille: Some(100),
            alerts: vec![HealthAlert {
                rule: HealthAlertRule::DiskLow,
                severity: HealthSeverity::Critical,
                since_ms: 1_000,
                value_milli: None,
                acknowledged_until_ms: None,
            }],
            ..DaemonHealth::default()
        };
        let en = daemon_health_items(Locale::new(Language::English), Some(&health), None);
        let es = daemon_health_items(Locale::new(Language::Spanish), Some(&health), None);
        assert_eq!(es[2].label, "1 ALERTA");
        for (en, es) in en.iter().zip(&es) {
            assert_ne!(en.hover, es.hover);
        }
        assert!(es[2].hover.contains("poco disco en las salidas (crítica)"));
        let quiet = daemon_health_items(
            Locale::new(Language::Spanish),
            Some(&DaemonHealth::default()),
            None,
        );
        assert_eq!(quiet[0].label, "CPU —");
        assert_eq!(quiet[2].label, "SIN ALERTAS");
    }

    #[test]
    fn a_report_that_stops_arriving_reads_stale() {
        let l = Locale::new(Language::English);
        let health = DaemonHealth {
            uptime_ms: 20_000,
            cpu_permille: Some(950),
            alerts: vec![HealthAlert {
                rule: HealthAlertRule::CpuSaturated,
                severity: HealthSeverity::Warning,
                since_ms: 8_000,
                value_milli: Some(950),
                acknowledged_until_ms: None,
            }],
            ..DaemonHealth::default()
        };
        let current = daemon_health_items(l, Some(&health), Some(Duration::from_secs(1)));
        assert_eq!(current[0].label, "CPU 95%");
        assert_eq!(current[0].tone, HealthTone::Fault);

        let stale = daemon_health_items(l, Some(&health), Some(Duration::from_secs(6)));
        let labels: Vec<_> = stale.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["CPU STALE", "GPU STALE", "ALERTS STALE"]);
        for item in stale {
            assert_eq!(item.tone, HealthTone::Pending);
            assert!(item.hover.contains("6.0 s"), "{}", item.hover);
        }
    }

    #[test]
    fn firing_alerts_color_and_name_themselves() {
        let l = Locale::new(Language::English);
        let health = DaemonHealth {
            uptime_ms: 20_000,
            cpu_permille: Some(950),
            gpu_permille: Some(800),
            alerts: vec![
                HealthAlert {
                    rule: HealthAlertRule::CpuSaturated,
                    severity: HealthSeverity::Warning,
                    since_ms: 8_000,
                    value_milli: Some(950),
                    acknowledged_until_ms: None,
                },
                HealthAlert {
                    rule: HealthAlertRule::OutputFailed,
                    severity: HealthSeverity::Critical,
                    since_ms: 19_000,
                    value_milli: Some(1_000),
                    acknowledged_until_ms: None,
                },
            ],
            notifications: vec![HealthNotification {
                sequence: 2,
                rule: HealthAlertRule::OutputFailed,
                severity: HealthSeverity::Critical,
                kind: HealthNotificationKind::Firing,
                at_ms: 19_000,
                value_milli: Some(1_000),
            }],
            silences: Vec::new(),
        };
        let items = daemon_health_items(l, Some(&health), None);
        assert_eq!(items[0].label, "CPU 95%");
        assert_eq!(items[0].tone, HealthTone::Fault);
        assert_eq!(items[1].tone, HealthTone::Pending);
        assert_eq!(items[2].label, "2 ALERTS");
        assert_eq!(items[2].tone, HealthTone::Fault);
        assert!(
            items[2]
                .hover
                .contains("CPU saturated (warning) for 12.0 s")
        );
        assert!(
            items[2]
                .hover
                .contains("output failed (critical) for 1.0 s")
        );
        assert!(items[2].hover.contains("output failed fired 1.0 s ago"));
        assert!(items[2].hover.lines().count() <= 3);
    }

    #[test]
    fn every_alert_rule_has_its_own_word_in_both_languages() {
        let en = Locale::new(Language::English);
        let es = Locale::new(Language::Spanish);
        let mut english = std::collections::BTreeSet::new();
        let mut spanish = std::collections::BTreeSet::new();
        for rule in HealthAlertRule::ALL {
            let msg = rule_word(rule);
            let english_word = en.text(msg);
            let spanish_word = es.text(msg);
            assert!(
                !english_word.is_empty(),
                "{} has no English word",
                rule.token()
            );
            assert!(
                !spanish_word.is_empty(),
                "{} has no Spanish word",
                rule.token()
            );
            assert_ne!(
                english_word,
                spanish_word,
                "{} is untranslated",
                rule.token()
            );
            assert!(
                english.insert(english_word),
                "{} shares the English word {english_word:?}",
                rule.token()
            );
            assert!(
                spanish.insert(spanish_word),
                "{} shares the Spanish word {spanish_word:?}",
                rule.token()
            );
        }
        assert_eq!(english.len(), HealthAlertRule::ALL.len());
        assert_eq!(spanish.len(), HealthAlertRule::ALL.len());
    }

    #[test]
    fn encoder_stream_and_sync_alerts_render_in_both_languages() {
        let health = DaemonHealth {
            uptime_ms: 12_000,
            alerts: vec![
                HealthAlert {
                    rule: HealthAlertRule::EncoderSaturated,
                    severity: HealthSeverity::Warning,
                    since_ms: 2_000,
                    value_milli: Some(4_000),
                    acknowledged_until_ms: None,
                },
                HealthAlert {
                    rule: HealthAlertRule::StreamReconnecting,
                    severity: HealthSeverity::Warning,
                    since_ms: 5_000,
                    value_milli: Some(2_000),
                    acknowledged_until_ms: None,
                },
                HealthAlert {
                    rule: HealthAlertRule::SyncDegraded,
                    severity: HealthSeverity::Info,
                    since_ms: 9_000,
                    value_milli: Some(250),
                    acknowledged_until_ms: None,
                },
            ],
            notifications: vec![HealthNotification {
                sequence: 1,
                rule: HealthAlertRule::EncoderSaturated,
                severity: HealthSeverity::Warning,
                kind: HealthNotificationKind::Firing,
                at_ms: 2_000,
                value_milli: Some(4_000),
            }],
            ..DaemonHealth::default()
        };
        let en = daemon_health_items(Locale::new(Language::English), Some(&health), None);
        assert_eq!(en[2].label, "3 ALERTS");
        assert_eq!(en[2].tone, HealthTone::Pending);
        for line in [
            "encoder queue saturated (warning) for 10.0 s",
            "streams reconnecting (warning) for 7.0 s",
            "clock sync degraded (info) for 3.0 s",
            "Last: encoder queue saturated fired 10.0 s ago",
        ] {
            assert!(en[2].hover.contains(line), "{line}: {}", en[2].hover);
        }
        assert!(en[2].hover.lines().count() <= 3);

        let es = daemon_health_items(Locale::new(Language::Spanish), Some(&health), None);
        assert_eq!(es[2].label, "3 ALERTAS");
        for word in [
            "cola del codificador saturada",
            "emisiones reconectándose",
            "sincronización de reloj degradada",
        ] {
            assert!(es[2].hover.contains(word), "{word}: {}", es[2].hover);
        }

        let quiet_en = daemon_health_items(
            Locale::new(Language::English),
            Some(&DaemonHealth::default()),
            None,
        );
        for family in ["encoder queues", "stream reconnects", "clock sync"] {
            assert!(
                quiet_en[2].hover.contains(family),
                "{family}: {}",
                quiet_en[2].hover
            );
        }
        let quiet_spanish = daemon_health_items(
            Locale::new(Language::Spanish),
            Some(&DaemonHealth::default()),
            None,
        );
        for family in [
            "colas del codificador",
            "reconexiones de emisiones",
            "sincronización de reloj",
        ] {
            assert!(
                quiet_spanish[2].hover.contains(family),
                "{family}: {}",
                quiet_spanish[2].hover
            );
        }
    }

    fn sync_sample(id: u128) -> SourceSyncSample {
        SourceSyncSample {
            input: WireInputId::new(NonZeroU128::new(id).unwrap()),
            kind: SourceSyncKind::Stream,
            state: SourceClockState::Running,
            input_rate_hz: 44_100,
            output_rate_hz: 48_000,
            drift_mppm: -12_345,
            correction_mppm: 12_001,
            buffer_us: 81_250,
            target_us: 80_000,
            resyncs: 0,
            underruns: 0,
            overruns: 0,
            picture_drops: 4,
            picture_repeats: 0,
            restarts: 1,
        }
    }

    fn sync_status(sources: Vec<SourceSyncSample>) -> SourceSyncStatusMessage {
        SourceSyncStatusMessage {
            server: ServerIdentity {
                engine_id: "engine".into(),
                project_id: "project".into(),
                state_epoch: 1,
                log_id: "log".into(),
            },
            sequence: 1,
            sources,
        }
    }

    #[test]
    fn source_sync_details_read_in_either_language() {
        let en = Locale::new(Language::English);
        let es = Locale::new(Language::Spanish);
        let sample = sync_sample(7);
        assert_eq!(sync_badge_text(en, &sample), "SYNC -12.3");
        assert_eq!(sync_badge_text(es, &sample), "SINC -12,3");
        assert_eq!(
            sync_detail_lines(en, &sample),
            [
                "Drift -12.3 ppm, correction +12.0 ppm".to_owned(),
                "Resampling ratio 0.918761 (44,100 Hz into 48,000 Hz)".to_owned(),
                "Buffer 81.2 ms, target 80.0 ms".to_owned(),
                "0 resyncs · 0 underruns · 0 overruns".to_owned(),
                "4 pictures dropped · 0 repeated · reconnections: 1".to_owned(),
            ]
        );
        assert!(sync_detail_lines(es, &sample)[1].starts_with("Relación de remuestreo 0,918761"));
        assert!(
            sync_badge_hover(es, &sample, "Cámara").contains("Cámara (emisión de red, en marcha)")
        );
        let status = sync_status(vec![sample]);
        let found = source_sync_sample(
            Some(&status),
            WireInputId::new(NonZeroU128::new(7).unwrap()),
        );
        assert_eq!(found, Some(&status.sources[0]));
    }

    #[test]
    fn source_sync_lamp_names_the_largest_drift_then_the_faults() {
        let en = Locale::new(Language::English);
        let name = |input: WireInputId| format!("Input {}", input.to_domain());
        assert!(source_sync_health_item(en, &[], name).is_none());
        let mut small = sync_sample(3);
        small.drift_mppm = 2_000;
        let item = source_sync_health_item(en, &[small, sync_sample(7)], name).unwrap();
        assert_eq!(item.label, "SYNC -12.3");
        assert_eq!(item.tone, HealthTone::Ready);
        assert!(item.hover.contains("2 drift-corrected"), "{}", item.hover);
        assert!(
            item.hover.contains("\nInput 7: drift -12.3 ppm"),
            "{}",
            item.hover
        );
        let mut faulted = sync_sample(7);
        faulted.underruns = 2;
        faulted.state = SourceClockState::Recovering;
        let item = source_sync_health_item(en, &[small, faulted], name).unwrap();
        assert_eq!(item.label, "SYNC 2 FAULTS");
        assert_eq!(item.tone, HealthTone::Pending);
        let mut priming = sync_sample(7);
        priming.state = SourceClockState::Priming;
        assert_eq!(source_sync_tone(&priming), HealthTone::Pending);
    }
}
