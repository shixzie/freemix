//! `LiveLAN` viewer-window state, gating and presentation (OR-017,
//! Protocol 2.57).
//!
//! The settings are replicated project data; each edit sends a
//! `live_lan_set` command built from the current configuration with only
//! the edited field changed. The window keeps only its open state and the
//! masked PIN being typed, plus the pure gate and status-chip wording so
//! every shell resolves and presents the same controls.

use core::fmt;

use fm_protocol::{
    LiveLanEntry, LiveLanSource, LiveLanState, LiveLanStatus, SecretEdit, live_lan_pin_is_valid,
};

use crate::ClientView;
use crate::edit_history::stinger_edit_lock_reason;
use crate::health_presentation::HealthTone;
use crate::i18n::{Locale, Msg};
use crate::input_workflow::InputGate;
use crate::switching::{ControlGate, ControlPermission};

/// The window's open state and the PIN being typed.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct LiveLanWindow {
    pub open: bool,
    /// The PIN typed and not sent yet; never logged or rendered unmasked.
    pub pin: String,
}

impl fmt::Debug for LiveLanWindow {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveLanWindow")
            .field("open", &self.open)
            .field("pin", &"***")
            .finish()
    }
}

impl LiveLanWindow {
    /// Closes the window and clears any typed PIN.
    pub fn close(&mut self) {
        self.open = false;
        self.pin.clear();
    }

    /// Drops anything but ASCII digits from the typed PIN.
    pub fn sanitize_pin(&mut self) {
        self.pin.retain(|character| character.is_ascii_digit());
    }

    /// Whether the typed PIN has a valid length and characters.
    #[must_use]
    pub fn pin_ready(&self) -> bool {
        live_lan_pin_is_valid(&self.pin)
    }

    /// Takes the typed PIN as a set edit, clearing the field.
    pub fn take_pin(&mut self) -> SecretEdit {
        SecretEdit::Set(core::mem::take(&mut self.pin))
    }
}

/// Why `LiveLAN` edits are unavailable, if they are: a session gate first
/// (connection, synchronized state, the project-edit permission), then the
/// project padlock.
#[must_use]
pub fn live_lan_block_reason(gate: ControlGate, view: Option<&ClientView>) -> Option<&'static str> {
    if let Some(refusal) =
        InputGate::from_control(gate).permission_refusal(ControlPermission::EditProject)
    {
        return Some(refusal.english());
    }
    stinger_edit_lock_reason(view)
}

/// The `LiveLAN` update for `config` and `pin`, when edits are allowed and an
/// output source names an output of the replicated view.
#[must_use]
pub fn live_lan_set(
    gate: ControlGate,
    view: &ClientView,
    config: LiveLanEntry,
    pin: SecretEdit,
) -> Option<(LiveLanEntry, SecretEdit)> {
    if live_lan_block_reason(gate, Some(view)).is_some() {
        return None;
    }
    if let LiveLanSource::Output(output) = config.source
        && !view.outputs.iter().any(|status| status.output == output)
    {
        return None;
    }
    Some((config, pin))
}

/// The status chip, its model tone, and an optional detail line.
#[must_use]
pub fn status_chip(
    l: Locale,
    state: LiveLanState,
) -> (&'static str, HealthTone, Option<&'static str>) {
    match state {
        LiveLanState::Off => (l.text(Msg::StreamOff), HealthTone::Idle, None),
        LiveLanState::Unavailable => (
            l.text(Msg::StreamUnavailable),
            HealthTone::Pending,
            Some(l.text(Msg::LiveLanUnavailableDetail)),
        ),
        LiveLanState::Starting => (l.text(Msg::StreamStarting), HealthTone::Pending, None),
        LiveLanState::Live => (l.text(Msg::Live), HealthTone::OnAir, None),
        LiveLanState::Failed => (
            l.text(Msg::ConnFailed),
            HealthTone::Fault,
            Some(l.text(Msg::LiveLanFailedDetail)),
        ),
    }
}

/// The status line for one replicated `LiveLAN` status snapshot.
#[must_use]
pub fn status_chip_of(
    l: Locale,
    status: &LiveLanStatus,
) -> (&'static str, HealthTone, Option<&'static str>) {
    status_chip(l, status.state)
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        EditHistoryStatus, EngineIdentity, FadeToBlackCurve, FadeToBlackPosition, FadeToBlackState,
        TransitionFavoriteStatus,
    };
    use fm_types::{OutputId, ProjectId};

    use super::*;
    use crate::{
        BusSelection, EditLocks, ManualTransitionStatus, OutputStatus, ProjectCursor, SwitcherState,
    };

    fn output(value: u128) -> OutputId {
        OutputId::new(NonZeroU128::new(value).unwrap())
    }

    fn gate() -> ControlGate {
        ControlGate::new(
            crate::StudioConnectionStatus::Ready,
            true,
            crate::SessionPermissions::all(),
        )
    }

    #[allow(clippy::too_many_lines)] // one complete replicated view fixture
    fn view() -> ClientView {
        let selection = BusSelection::new(
            fm_types::InputId::new(NonZeroU128::new(1).unwrap()),
            fm_types::InputId::new(NonZeroU128::new(2).unwrap()),
        );
        let live = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        ClientView {
            cursor: ProjectCursor {
                project_id: ProjectId::new(NonZeroU128::new(1).unwrap()),
                engine: EngineIdentity {
                    engine_id: "e".into(),
                    state_epoch: 1,
                    log_id: "l".into(),
                },
                revision: Revision::new(1),
            },
            show_name: "Show".into(),
            inputs: Vec::new(),
            input_names: Vec::new(),
            outputs: vec![OutputStatus {
                output: output(1),
                name: "Program".into(),
                aux_bus: None,
                mix_minus: None,
            }],
            input_audio_strips: Vec::new(),
            stingers: Vec::new(),
            streams: Vec::new(),
            recordings: Vec::new(),
            desired_overlays: Vec::new(),
            realized_overlays: Vec::new(),
            switcher: SwitcherState {
                desired: selection,
                realized: selection,
                desired_manual_transition: ManualTransitionStatus::Inactive,
                realized_manual_transition: ManualTransitionStatus::Inactive,
                desired_fade_to_black: live,
                realized_fade_to_black: live,
                runtime_generation: Some(1),
            },
            edit_locks: EditLocks::default(),
            edit_history: EditHistoryStatus::EMPTY,
            transition_favorites: TransitionFavoriteStatus::defaults(),
            input_lifecycle: Vec::new(),
            input_categories: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            scope_monitor: fm_protocol::WireScopeMonitorSettings::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: Vec::new(),
            frozen_inputs: Vec::new(),
            display_outputs: Vec::new(),
            display_output_states: Vec::new(),
            display_inventory: None,
            network_streams: Vec::new(),
            capture_inputs: Vec::new(),
            capture_inventory: None,
            system_audio_inputs: Vec::new(),
            system_audio_inventory: None,
            audio_output_inventory: None,
            web_access: None,
            still_inputs: BTreeMap::new(),
            paged: BTreeMap::new(),
            screen_capture_inputs: Vec::new(),
            screen_capture_inventory: None,
            stream_targets: Vec::new(),
            live_lan: LiveLanEntry::default(),
            live_lan_status: LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    #[test]
    fn window_pin_state_redacts_sanitizes_takes_and_clears() {
        let mut window = LiveLanWindow {
            open: true,
            pin: "12ab34-".into(),
        };
        let debug = format!("{window:?}");
        assert!(!debug.contains("12ab34"));
        assert!(debug.contains("***"));
        window.sanitize_pin();
        assert_eq!(window.pin, "1234");
        assert!(window.pin_ready());
        assert_eq!(window.take_pin(), SecretEdit::Set("1234".into()));
        assert!(window.pin.is_empty());
        assert!(!window.pin_ready());
        window.pin = "99".into();
        window.close();
        assert!(!window.open);
        assert!(window.pin.is_empty());
    }

    #[test]
    fn gating_source_resolution_and_status_chips_share_the_model_rules() {
        let view = view();
        assert_eq!(live_lan_block_reason(gate(), Some(&view)), None);
        let disconnected = ControlGate::new(
            crate::StudioConnectionStatus::Disconnected,
            false,
            crate::SessionPermissions::all(),
        );
        assert!(live_lan_block_reason(disconnected, Some(&view)).is_some());
        let mut locked = view.clone();
        locked.edit_locks.project = true;
        assert!(live_lan_block_reason(gate(), Some(&locked)).is_some());
        let config = LiveLanEntry {
            source: LiveLanSource::Output(output(1)),
            ..LiveLanEntry::default()
        };
        assert_eq!(
            live_lan_set(gate(), &view, config, SecretEdit::Set("1234".into())),
            Some((config, SecretEdit::Set("1234".into())))
        );
        let missing = LiveLanEntry {
            source: LiveLanSource::Output(output(2)),
            ..config
        };
        assert_eq!(live_lan_set(gate(), &view, missing, SecretEdit::Keep), None);
        assert_eq!(
            live_lan_set(disconnected, &view, config, SecretEdit::Keep),
            None
        );
        assert_eq!(
            status_chip(Locale::ENGLISH, LiveLanState::Live),
            ("LIVE", HealthTone::OnAir, None)
        );
        assert_eq!(
            status_chip(Locale::ENGLISH, LiveLanState::Unavailable),
            (
                "UNAVAILABLE",
                HealthTone::Pending,
                Some(Msg::LiveLanUnavailableDetail.en())
            )
        );
        assert_eq!(
            status_chip(Locale::ENGLISH, LiveLanState::Failed).1,
            HealthTone::Fault
        );
        assert_eq!(
            status_chip(Locale::ENGLISH, LiveLanState::Off),
            ("OFF", HealthTone::Idle, None)
        );
        assert_eq!(
            status_chip(Locale::ENGLISH, LiveLanState::Starting).1,
            HealthTone::Pending
        );
    }
}
