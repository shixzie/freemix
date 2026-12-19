//! Health alert rule units and presentation (RC-015, Protocol 2.109/2.112).
//!
//! Alert thresholds are authored in milli units and shown in each rule's
//! natural unit; the console words severities and refused settings from the
//! same catalog messages. These helpers live here so any shell shows the
//! identical bounds and wording.

use fm_protocol::{
    AlertReading, AlertRuleError, AlertSeverity, HealthAlertAction, HealthAlertRule,
    MAX_ALERT_HOLD_MS,
};

use crate::ClientView;
use crate::edit_history::stinger_edit_lock_reason;
use crate::i18n::Msg;
use crate::input_workflow::InputGate;
use crate::switching::{ControlGate, ControlPermission};

/// How long the Acknowledge key acknowledges a firing alert.
pub const ACKNOWLEDGE_MINUTES: u64 = 15;
/// How long the Silence key silences a rule.
pub const SILENCE_MINUTES: u64 = 60;

/// Whether the Health alerts window is open.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HealthAlertsWindow {
    pub open: bool,
}

impl HealthAlertsWindow {
    /// Closes the Health alerts window.
    pub fn close(&mut self) {
        self.open = false;
    }
}

/// Why no alert key works now: the session gates for transition authority,
/// then a missing health report.
#[must_use]
pub fn alert_block_reason(gate: ControlGate, has_report: bool) -> Option<&'static str> {
    if let Some(refusal) =
        InputGate::from_control(gate).permission_refusal(ControlPermission::Transition)
    {
        return Some(refusal.english());
    }
    (!has_report).then_some(Msg::HealthAlertsReasonNoReport.en())
}

/// Why alert-rule setting fields are unavailable: the project-edit permission
/// gate, then the project padlock.
#[must_use]
pub fn rule_edit_block_reason(
    gate: ControlGate,
    view: Option<&ClientView>,
) -> Option<&'static str> {
    if let Some(refusal) =
        InputGate::from_control(gate).permission_refusal(ControlPermission::EditProject)
    {
        return Some(refusal.english());
    }
    stinger_edit_lock_reason(view)
}

/// The Acknowledge request for a firing alert.
#[must_use]
pub const fn acknowledge_action() -> HealthAlertAction {
    HealthAlertAction::Acknowledge {
        duration_ms: ACKNOWLEDGE_MINUTES * 60_000,
    }
}

/// The Silence request for a rule.
#[must_use]
pub const fn silence_action() -> HealthAlertAction {
    HealthAlertAction::Silence {
        duration_ms: SILENCE_MINUTES * 60_000,
    }
}

/// A threshold (the reading times 1000) in the unit the window shows it.
#[must_use]
pub fn display_value(rule: HealthAlertRule, milli: i64) -> f64 {
    rule.reading().shown(milli)
}

/// [`display_value`]'s inverse, rounded to a whole milli unit.
#[must_use]
pub fn milli_value(rule: HealthAlertRule, shown: f64) -> i64 {
    rule.reading().milli(shown)
}

/// The unit a rule's thresholds are shown in.
#[must_use]
pub const fn unit(rule: HealthAlertRule) -> Msg {
    match rule.reading() {
        AlertReading::Share => Msg::HealthRuleUnitPercent,
        AlertReading::Bytes => Msg::HealthRuleUnitGib,
        AlertReading::PerSecond => Msg::HealthRuleUnitPerSecond,
        AlertReading::Count => Msg::HealthRuleUnitCount,
    }
}

/// The localized name of one alert severity.
#[must_use]
pub const fn severity_label(severity: AlertSeverity) -> Msg {
    match severity {
        AlertSeverity::Info => Msg::AlertSeverityInfo,
        AlertSeverity::Warning => Msg::AlertSeverityWarning,
        AlertSeverity::Critical => Msg::AlertSeverityCritical,
    }
}

/// The catalog message explaining a refused rule setting.
#[must_use]
pub const fn rule_error_text(rule: HealthAlertRule, error: AlertRuleError) -> Msg {
    match error {
        AlertRuleError::Hysteresis if rule.fires_above() => Msg::HealthRuleRefusedBandBelow,
        AlertRuleError::Hysteresis => Msg::HealthRuleRefusedBandAbove,
        _ => Msg::HealthRuleRefusedRange,
    }
}

/// A hold typed in seconds, in milliseconds, within the protocol's bound.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped first
pub fn hold_ms(seconds: f64) -> u32 {
    (seconds * 1000.0)
        .round()
        .clamp(0.0, f64::from(MAX_ALERT_HOLD_MS)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_show_in_their_rules_units() {
        let cases = [
            (HealthAlertRule::CpuSaturated, 900, 90.0),
            (HealthAlertRule::DiskLow, 1_073_741_824_000, 1.0),
            (HealthAlertRule::FramesDropped, 1_500, 1.5),
            (HealthAlertRule::OutputFailed, 2_000, 2.0),
        ];
        for (rule, milli, shown) in cases {
            assert!(
                (display_value(rule, milli) - shown).abs() < 1e-9,
                "{rule:?}"
            );
            assert_eq!(milli_value(rule, shown), milli, "{rule:?}");
        }
        assert_eq!(
            unit(HealthAlertRule::CpuSaturated),
            Msg::HealthRuleUnitPercent
        );
        assert_eq!(unit(HealthAlertRule::DiskLow), Msg::HealthRuleUnitGib);
        assert_eq!(
            unit(HealthAlertRule::FramesDropped),
            Msg::HealthRuleUnitPerSecond
        );
        assert_eq!(
            unit(HealthAlertRule::OutputFailed),
            Msg::HealthRuleUnitCount
        );
    }

    #[test]
    fn severities_and_refused_settings_are_worded() {
        assert_eq!(severity_label(AlertSeverity::Info), Msg::AlertSeverityInfo);
        assert_eq!(
            severity_label(AlertSeverity::Warning),
            Msg::AlertSeverityWarning
        );
        assert_eq!(
            severity_label(AlertSeverity::Critical),
            Msg::AlertSeverityCritical
        );
        assert_eq!(
            rule_error_text(HealthAlertRule::CpuSaturated, AlertRuleError::Hysteresis),
            Msg::HealthRuleRefusedBandBelow
        );
        assert_eq!(
            rule_error_text(HealthAlertRule::DiskLow, AlertRuleError::Hysteresis),
            Msg::HealthRuleRefusedBandAbove
        );
        assert_eq!(
            rule_error_text(HealthAlertRule::OutputFailed, AlertRuleError::OutOfRange),
            Msg::HealthRuleRefusedRange
        );
        assert_eq!(
            rule_error_text(HealthAlertRule::OutputFailed, AlertRuleError::Hold),
            Msg::HealthRuleRefusedRange
        );
    }

    #[test]
    fn window_gating_and_actions_use_the_shared_rules() {
        let ready = ControlGate::new(
            crate::StudioConnectionStatus::Ready,
            true,
            crate::SessionPermissions::all(),
        );
        let disconnected = ControlGate::new(
            crate::StudioConnectionStatus::Disconnected,
            false,
            crate::SessionPermissions::all(),
        );
        assert!(alert_block_reason(disconnected, true).is_some());
        assert_eq!(
            alert_block_reason(ready, false),
            Some(Msg::HealthAlertsReasonNoReport.en())
        );
        assert_eq!(alert_block_reason(ready, true), None);
        assert_eq!(rule_edit_block_reason(ready, None), None);
        let no_edit = ControlGate::new(
            crate::StudioConnectionStatus::Ready,
            true,
            crate::SessionPermissions::none(),
        );
        assert_eq!(
            rule_edit_block_reason(no_edit, None),
            Some(crate::Refusal::PermissionDenied(ControlPermission::EditProject).english())
        );
        assert_eq!(
            acknowledge_action(),
            HealthAlertAction::Acknowledge {
                duration_ms: ACKNOWLEDGE_MINUTES * 60_000,
            }
        );
        assert_eq!(
            silence_action(),
            HealthAlertAction::Silence {
                duration_ms: SILENCE_MINUTES * 60_000,
            }
        );
        let mut window = HealthAlertsWindow::default();
        assert!(!window.open);
        window.open = true;
        window.close();
        assert!(!window.open);
    }

    #[test]
    fn hold_seconds_round_and_clamp_to_milliseconds() {
        assert_eq!(hold_ms(0.0), 0);
        assert_eq!(hold_ms(1.5), 1_500);
        assert_eq!(hold_ms(0.0006), 1);
        assert_eq!(hold_ms(-3.0), 0);
        assert_eq!(hold_ms(1_000_000.0), MAX_ALERT_HOLD_MS);
    }
}
