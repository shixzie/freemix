//! The daemon's utilization and alerts in the status bar's health strip
//! (`RC-015`), painted from the shared toolkit-free presentation helpers.
//!
//! A daemon that reports `health_status` (Protocol 2.100) gets three more
//! lamps: `CPU` (the daemon process's share of every logical CPU), `GPU` (the
//! proxy: timestamped compositor render-pass time per wall second), and an
//! alert lamp that is green while nothing fires and names every firing alert
//! otherwise, with the most recent notification in its help. Once no
//! `health_status` has arrived for
//! [`fm_ui_model::health_presentation::HEALTH_STALE_AFTER`] while connected,
//! all three read stale (amber) rather than showing the last report as
//! current.

#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
use crate::StudioUiState;
#[cfg(test)]
use crate::health::HealthItem;
#[cfg(test)]
use crate::l10n::Locale;

pub(crate) use fm_ui_model::health_presentation::{alert_text, rule_word};

/// The health strip's daemon lamps, when the daemon reports its health;
/// `age` is how long ago the latest report arrived.
#[cfg(test)]
pub(crate) fn health_items(
    l: Locale,
    state: &StudioUiState,
    age: Option<Duration>,
) -> Vec<HealthItem> {
    fm_ui_model::health_presentation::daemon_health_items(
        l,
        state.health.as_deref().map(|status| &status.health),
        age,
    )
    .into_iter()
    .map(HealthItem::from)
    .collect()
}

#[cfg(test)]
mod tests {
    use fm_protocol::{
        DaemonHealth, HealthAlert, HealthAlertRule, HealthNotification, HealthNotificationKind,
        HealthSeverity, HealthStatusMessage, ServerIdentity,
    };
    use fm_ui_model::i18n::Language;

    use super::*;
    use crate::theme::Tone;

    fn state(health: DaemonHealth) -> StudioUiState {
        let mut state = StudioUiState::new(crate::StudioConnectionStatus::Ready);
        state.health = Some(Box::new(HealthStatusMessage {
            server: ServerIdentity {
                engine_id: "e".into(),
                project_id: "1".into(),
                state_epoch: 1,
                log_id: "l".into(),
            },
            sequence: 1,
            health,
            request_id: None,
        }));
        state
    }

    #[test]
    fn no_health_adds_no_lamp() {
        let l = Locale::new(Language::English);
        let state = StudioUiState::new(crate::StudioConnectionStatus::Ready);
        assert_eq!(health_items(l, &state, None), []);
    }

    #[test]
    fn quiet_daemon_reads_green_with_unavailable_gpu() {
        let l = Locale::new(Language::English);
        let items = health_items(
            l,
            &state(DaemonHealth {
                uptime_ms: 5_000,
                cpu_permille: Some(124),
                ..DaemonHealth::default()
            }),
            None,
        );
        let labels: Vec<_> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["CPU 12%", "GPU —", "NO ALERTS"]);
        assert_eq!(items[0].tone, Tone::Ready);
        assert_eq!(items[1].tone, Tone::Idle);
        assert_eq!(items[2].tone, Tone::Ready);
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
        let en = health_items(Locale::new(Language::English), &state(health.clone()), None);
        let es = health_items(Locale::new(Language::Spanish), &state(health), None);
        assert_eq!(es[2].label, "1 ALERTA");
        for (en, es) in en.iter().zip(&es) {
            assert_ne!(en.hover, es.hover);
        }
        assert!(es[2].hover.contains("poco disco en las salidas (crítica)"));
        let quiet = health_items(
            Locale::new(Language::Spanish),
            &state(DaemonHealth::default()),
            None,
        );
        assert_eq!(quiet[0].label, "CPU —");
        assert_eq!(quiet[2].label, "SIN ALERTAS");
    }

    /// While connected, a daemon whose `health_status` stopped arriving
    /// reads stale on every lamp instead of its last report as current.
    #[test]
    fn a_report_that_stops_arriving_reads_stale() {
        let l = Locale::new(Language::English);
        let state = state(DaemonHealth {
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
        });
        let current = health_items(l, &state, Some(Duration::from_secs(1)));
        assert_eq!(current[0].label, "CPU 95%");
        assert_eq!(current[0].tone, Tone::Fault);

        let mut tracker = crate::health::HealthTracker::default();
        let arrived = std::time::Instant::now();
        tracker.observe(&state, arrived);
        // The same report seen again later does not refresh it.
        tracker.observe(&state, arrived + Duration::from_secs(4));
        let items =
            crate::health::health_items(l, &state, &tracker, arrived + Duration::from_secs(6));
        let labels: Vec<_> = items
            .iter()
            .rev()
            .take(3)
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(labels, ["ALERTS STALE", "GPU STALE", "CPU STALE"]);
        for item in items.iter().rev().take(3) {
            assert_eq!(item.tone, Tone::Pending);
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
        let items = health_items(l, &state(health), None);
        assert_eq!(items[0].label, "CPU 95%");
        assert_eq!(items[0].tone, Tone::Fault);
        assert_eq!(items[1].tone, Tone::Pending);
        assert_eq!(items[2].label, "2 ALERTS");
        assert_eq!(items[2].tone, Tone::Fault);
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

    /// Every rule the daemon can report has its own non-empty word in both
    /// languages, so no two alerts read alike.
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

    /// The encoder, stream, and sync rules added in Protocol 2.108 name
    /// themselves in the alert lamp's help, in English and Spanish.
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
        let en = health_items(Locale::new(Language::English), &state(health.clone()), None);
        assert_eq!(en[2].label, "3 ALERTS");
        assert_eq!(en[2].tone, Tone::Pending);
        for line in [
            "encoder queue saturated (warning) for 10.0 s",
            "streams reconnecting (warning) for 7.0 s",
            "clock sync degraded (info) for 3.0 s",
            "Last: encoder queue saturated fired 10.0 s ago",
        ] {
            assert!(en[2].hover.contains(line), "{line}: {}", en[2].hover);
        }
        assert!(en[2].hover.lines().count() <= 3);

        let es = health_items(Locale::new(Language::Spanish), &state(health), None);
        assert_eq!(es[2].label, "3 ALERTAS");
        for word in [
            "cola del codificador saturada",
            "emisiones reconectándose",
            "sincronización de reloj degradada",
        ] {
            assert!(es[2].hover.contains(word), "{word}: {}", es[2].hover);
        }

        // The quiet lamp's help names the new rule families too.
        let quiet_en = health_items(
            Locale::new(Language::English),
            &state(DaemonHealth::default()),
            None,
        );
        for family in ["encoder queues", "stream reconnects", "clock sync"] {
            assert!(
                quiet_en[2].hover.contains(family),
                "{family}: {}",
                quiet_en[2].hover
            );
        }
        let quiet_spanish = health_items(
            Locale::new(Language::Spanish),
            &state(DaemonHealth::default()),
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
}
