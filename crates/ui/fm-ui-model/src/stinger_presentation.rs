//! Toolkit-free Stinger slot readiness, card, editor and summary presentation.
//!
//! Stinger cards derive their state from replicated slot readiness, choose
//! between firing and configuring, and word their tooltip; the configuration
//! card picks the media to assign and prints the replicated settings or the
//! defaults ASSIGN would apply. Drawing, colors and channel chrome stay in the
//! shell.

use core::fmt::Write as _;

use fm_protocol::{StingerAudioPolicy, StingerMissingMediaFallback, StingerReadiness};
use fm_types::InputId;

use crate::health_presentation::HealthTone;
use crate::i18n::{Arg, Locale, Msg};
use crate::monitor_presentation::label_for_input;
use crate::{ClientView, StingerStatus};

/// The default cut point Studio uses for an unconfigured slot: half of the
/// shared transition duration, so firing at that duration is always valid.
#[must_use]
pub const fn default_stinger_cut_point_frames(duration_frames: u32) -> u32 {
    duration_frames / 2
}

/// Studio-local selection for the Stinger configuration row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StingerEditor {
    /// The one-based slot being configured.
    pub slot: u8,
    /// The explicitly chosen media input, if any.
    pub media: Option<InputId>,
}

impl Default for StingerEditor {
    fn default() -> Self {
        Self {
            slot: 1,
            media: None,
        }
    }
}

/// The replicated descriptor of one configured slot.
#[must_use]
pub fn configured_stinger(view: &ClientView, slot: u8) -> Option<&StingerStatus> {
    view.stingers.iter().find(|status| status.slot == slot)
}

/// The media the configuration row would assign: the operator's explicit
/// choice while it still exists, else the slot's current media, else Preview.
#[must_use]
pub fn stinger_editor_media(view: &ClientView, editor: StingerEditor) -> Option<InputId> {
    editor
        .media
        .filter(|input| view.inputs.contains(input))
        .or_else(|| {
            configured_stinger(view, editor.slot)
                .map(|status| status.media_input)
                .filter(|input| view.inputs.contains(input))
        })
        .or_else(|| {
            let preview = view.switcher.desired.preview;
            view.inputs.contains(&preview).then_some(preview)
        })
}

/// One Stinger slot's readiness as the cards, menu and configuration show it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StingerSlotState {
    Unavailable,
    Unconfigured,
    Readiness(StingerReadiness),
}

/// One Stinger slot's readiness label, tone and whether it can fire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StingerSlotPresentation {
    pub label: &'static str,
    pub tone: HealthTone,
    pub ready: bool,
}

/// The readiness of `slot` from the replicated Stinger statuses.
#[must_use]
pub fn stinger_slot_state(stingers: Option<&[StingerStatus]>, slot: u8) -> StingerSlotState {
    let Some(stingers) = stingers else {
        return StingerSlotState::Unavailable;
    };
    stingers
        .iter()
        .find(|status| status.slot == slot)
        .map_or(StingerSlotState::Unconfigured, |status| {
            StingerSlotState::Readiness(status.readiness)
        })
}

/// The label, tone and ready flag for one Stinger slot state.
#[must_use]
pub fn stinger_slot_presentation(state: StingerSlotState) -> StingerSlotPresentation {
    match state {
        StingerSlotState::Unavailable => StingerSlotPresentation {
            label: Msg::StingerStateUnavailable.en(),
            tone: HealthTone::Idle,
            ready: false,
        },
        StingerSlotState::Unconfigured => StingerSlotPresentation {
            label: Msg::StingerUnconfigured.en(),
            tone: HealthTone::Idle,
            ready: false,
        },
        StingerSlotState::Readiness(StingerReadiness::NotRequested) => StingerSlotPresentation {
            label: Msg::StingerNotRequested.en(),
            tone: HealthTone::Pending,
            ready: false,
        },
        StingerSlotState::Readiness(StingerReadiness::Ready) => StingerSlotPresentation {
            label: Msg::StingerReady.en(),
            tone: HealthTone::Ready,
            ready: true,
        },
        StingerSlotState::Readiness(StingerReadiness::Missing) => StingerSlotPresentation {
            label: Msg::StingerMissing.en(),
            tone: HealthTone::Fault,
            ready: false,
        },
    }
}

/// Lamp tone of one Stinger slot state.
#[must_use]
pub const fn stinger_slot_tone(state: StingerSlotState) -> HealthTone {
    match state {
        StingerSlotState::Unavailable | StingerSlotState::Unconfigured => HealthTone::Idle,
        StingerSlotState::Readiness(StingerReadiness::Ready) => HealthTone::Ready,
        StingerSlotState::Readiness(StingerReadiness::NotRequested) => HealthTone::Pending,
        StingerSlotState::Readiness(StingerReadiness::Missing) => HealthTone::Fault,
    }
}

/// What a click on one Stinger slot card does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StingerCardClick {
    /// Fire the slot from Preview to Program.
    Fire,
    /// Select the slot in the Configure section below the grid.
    Configure,
}

/// A ready slot fires when the transition gates allow it; any other click
/// only selects the slot for configuration, which is local and harmless.
#[must_use]
pub const fn stinger_card_click(ready: bool, can_fire: bool) -> StingerCardClick {
    if ready && can_fire {
        StingerCardClick::Fire
    } else {
        StingerCardClick::Configure
    }
}

/// The card's tooltip: slot and readiness, media, and what a click does.
#[must_use]
pub fn stinger_card_tooltip(
    l: Locale,
    slot: u8,
    state: StingerSlotState,
    media: Option<&str>,
    reason: &str,
    click: StingerCardClick,
) -> String {
    let presentation = stinger_slot_presentation(state);
    let mut tooltip = l.format(
        Msg::StingerCardTitle,
        &[
            ("slot", Arg::Plain(u64::from(slot))),
            ("state", Arg::Str(l.tr(presentation.label))),
        ],
    );
    if let Some(media) = media {
        let _ = write!(
            tooltip,
            "\n{}",
            l.format(Msg::StingerCardMedia, &[("name", Arg::Str(media))])
        );
    }
    match click {
        StingerCardClick::Fire => {
            let _ = write!(tooltip, "\n{}", l.text(Msg::StingerCardFire));
        }
        StingerCardClick::Configure if presentation.ready => {
            let _ = write!(
                tooltip,
                "\n{}\n{}",
                l.format(
                    Msg::StingerCardCannotFire,
                    &[("reason", Arg::Str(l.tr(reason)))]
                ),
                l.text(Msg::StingerCardConfigure)
            );
        }
        StingerCardClick::Configure => {
            let _ = write!(
                tooltip,
                "\n{} · {}",
                l.text(Msg::StingerCardNotReady),
                l.text(Msg::StingerCardConfigure)
            );
        }
    }
    tooltip
}

/// The audio policy in words.
const fn audio_policy_text(policy: StingerAudioPolicy) -> Msg {
    match policy {
        StingerAudioPolicy::Muted => Msg::StingerAudioMuted,
        StingerAudioPolicy::StingerOnly => Msg::StingerAudioOnly,
        StingerAudioPolicy::MixWithProgram => Msg::StingerAudioMixed,
    }
}

/// The missing-media fallback in words.
const fn fallback_text(fallback: StingerMissingMediaFallback) -> Msg {
    match fallback {
        StingerMissingMediaFallback::Cut => Msg::StingerFallbackCut,
        StingerMissingMediaFallback::Fade => Msg::StingerFallbackFade,
        StingerMissingMediaFallback::KeepProgram => Msg::StingerFallbackKeep,
    }
}

const fn yes_no(value: bool) -> Msg {
    if value { Msg::WordYes } else { Msg::WordNo }
}

fn frames_text(l: Locale, frames: u32) -> String {
    l.format(Msg::FramesSuffix, &[("frames", Arg::from(frames))])
}

/// One-line summary of a slot's replicated configuration.
#[must_use]
pub fn stinger_summary(l: Locale, view: &ClientView, slot: u8) -> String {
    let slot_arg = ("slot", Arg::Plain(u64::from(slot)));
    let Some(status) = configured_stinger(view, slot) else {
        return l.format(Msg::StingerNotConfigured, &[slot_arg]);
    };
    l.format(
        Msg::StingerSummary,
        &[
            slot_arg,
            (
                "media",
                Arg::Str(&label_for_input(l, view, status.media_input)),
            ),
            ("cut", Arg::Str(&frames_text(l, status.cut_point_frames))),
            ("preload", Arg::Str(l.text(yes_no(status.preload)))),
            (
                "audio",
                Arg::Str(l.text(audio_policy_text(status.audio_policy))),
            ),
            (
                "fallback",
                Arg::Str(l.text(fallback_text(status.missing_media_fallback))),
            ),
        ],
    )
}

/// Labelled facts about one slot for the Configure section: the replicated
/// settings of a configured slot, or the defaults ASSIGN applies to an empty one.
#[must_use]
pub fn stinger_details(
    l: Locale,
    view: &ClientView,
    slot: u8,
    duration_frames: u32,
) -> [(&'static str, String); 4] {
    let labels = [
        l.text(Msg::StingerCutPoint),
        l.text(Msg::StingerPreload),
        l.text(Msg::StingerAudio),
        l.text(Msg::StingerFallback),
    ];
    let (values, defaults) = match configured_stinger(view, slot) {
        Some(status) => (
            [
                frames_text(l, status.cut_point_frames),
                l.text(yes_no(status.preload)).to_owned(),
                l.text(audio_policy_text(status.audio_policy)).to_owned(),
                l.text(fallback_text(status.missing_media_fallback))
                    .to_owned(),
            ],
            false,
        ),
        // An empty slot lists exactly what ASSIGN would configure.
        None => (
            [
                frames_text(l, default_stinger_cut_point_frames(duration_frames)),
                l.text(Msg::WordYes).to_owned(),
                l.text(Msg::StingerAudioMixed).to_owned(),
                l.text(Msg::StingerFallbackCut).to_owned(),
            ],
            true,
        ),
    };
    let mut values = values.into_iter().map(|value| {
        if defaults {
            l.format(Msg::WithDefault, &[("value", Arg::Str(&value))])
        } else {
            value
        }
    });
    labels.map(|label| (label, values.next().unwrap_or_default()))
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
    use fm_types::ProjectId;

    use super::*;
    use crate::i18n::Language;
    use crate::{
        BusSelection, EditLocks, InputLifecycleStatus, ManualTransitionStatus, ProjectCursor,
        SwitcherState,
    };

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn stinger(slot: u8, readiness: StingerReadiness) -> StingerStatus {
        StingerStatus {
            slot,
            media_input: input(1),
            preload: true,
            cut_point_frames: 10,
            audio_policy: StingerAudioPolicy::StingerOnly,
            missing_media_fallback: StingerMissingMediaFallback::Fade,
            readiness,
        }
    }

    #[allow(clippy::too_many_lines)] // one complete deterministic replicated view
    fn fixture_view(stingers: Vec<StingerStatus>) -> ClientView {
        let inputs = vec![input(1), input(2), input(3)];
        let input_names = vec!["Camera".into(), "Clip".into(), "Third".into()];
        let selection = BusSelection::new(input(1), input(2));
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
            inputs: inputs.clone(),
            input_names,
            outputs: Vec::new(),
            input_audio_strips: Vec::new(),
            stingers,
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
            input_lifecycle: inputs
                .iter()
                .map(|_| InputLifecycleStatus::default())
                .collect(),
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
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    #[test]
    fn slot_readiness_presentation_and_card_clicks_follow_state() {
        assert_eq!(stinger_slot_state(None, 1), StingerSlotState::Unavailable);
        assert_eq!(
            stinger_slot_state(Some(&[]), 1),
            StingerSlotState::Unconfigured
        );
        let statuses = [stinger(3, StingerReadiness::Ready)];
        assert_eq!(
            stinger_slot_state(Some(&statuses), 3),
            StingerSlotState::Readiness(StingerReadiness::Ready)
        );
        for (state, label, tone, ready) in [
            (
                StingerSlotState::Unavailable,
                "STATE UNAVAILABLE",
                HealthTone::Idle,
                false,
            ),
            (
                StingerSlotState::Unconfigured,
                "UNCONFIGURED",
                HealthTone::Idle,
                false,
            ),
            (
                StingerSlotState::Readiness(StingerReadiness::NotRequested),
                "NOT REQUESTED",
                HealthTone::Pending,
                false,
            ),
            (
                StingerSlotState::Readiness(StingerReadiness::Ready),
                "READY",
                HealthTone::Ready,
                true,
            ),
            (
                StingerSlotState::Readiness(StingerReadiness::Missing),
                "MISSING",
                HealthTone::Fault,
                false,
            ),
        ] {
            let presentation = stinger_slot_presentation(state);
            assert_eq!(presentation.label, label, "{state:?}");
            assert_eq!(presentation.tone, tone, "{state:?}");
            assert_eq!(presentation.ready, ready, "{state:?}");
            assert_eq!(stinger_slot_tone(state), tone, "{state:?}");
        }
        assert_eq!(stinger_card_click(true, true), StingerCardClick::Fire);
        assert_eq!(stinger_card_click(true, false), StingerCardClick::Configure);
        assert_eq!(stinger_card_click(false, true), StingerCardClick::Configure);
    }

    #[test]
    fn card_tooltip_words_state_media_and_click() {
        let en = Locale::ENGLISH;
        let ready = StingerSlotState::Readiness(StingerReadiness::Ready);
        assert_eq!(
            stinger_card_tooltip(en, 3, ready, Some("Camera"), "", StingerCardClick::Fire),
            "Stinger S3 · READY\nMedia: Camera\nClick: fire from Preview to Program"
        );
        assert_eq!(
            stinger_card_tooltip(
                en,
                3,
                ready,
                None,
                "no transition permission",
                StingerCardClick::Configure
            ),
            "Stinger S3 · READY\nCannot fire: no transition permission\nClick: configure this slot below"
        );
        assert_eq!(
            stinger_card_tooltip(
                en,
                4,
                StingerSlotState::Unconfigured,
                None,
                "",
                StingerCardClick::Configure
            ),
            "Stinger S4 · UNCONFIGURED\nNot ready to fire · Click: configure this slot below"
        );
    }

    #[test]
    fn summary_details_and_editor_media_read_replicated_or_default_slots() {
        assert_eq!(default_stinger_cut_point_frames(30), 15);
        let view = fixture_view(vec![stinger(3, StingerReadiness::Ready)]);
        assert!(configured_stinger(&view, 4).is_none());
        // Unconfigured slot without a choice: the desired Preview input.
        assert_eq!(
            stinger_editor_media(
                &view,
                StingerEditor {
                    slot: 1,
                    media: None
                }
            ),
            Some(input(2))
        );
        // Configured slot without a choice: its current media.
        assert_eq!(
            stinger_editor_media(
                &view,
                StingerEditor {
                    slot: 3,
                    media: None
                }
            ),
            Some(input(1))
        );
        // An explicit choice wins while it still exists.
        assert_eq!(
            stinger_editor_media(
                &view,
                StingerEditor {
                    slot: 3,
                    media: Some(input(2))
                }
            ),
            Some(input(2))
        );
        assert_eq!(
            stinger_editor_media(
                &view,
                StingerEditor {
                    slot: 3,
                    media: Some(input(9))
                }
            ),
            Some(input(1))
        );
        let en = Locale::ENGLISH;
        assert_eq!(
            stinger_summary(en, &view, 3),
            "S3: Camera · cut point 10 fr · preload yes · audio stinger only · fallback fade"
        );
        assert_eq!(stinger_summary(en, &view, 4), "S4 is not configured");
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            stinger_summary(spanish, &view, 3),
            "S3: Camera · punto de corte 10 fr · precarga sí · audio solo stinger · \
             alternativa fundido"
        );
        assert_eq!(
            stinger_details(en, &view, 3, 30),
            [
                ("Cut point", "10 fr".to_owned()),
                ("Preload", "yes".to_owned()),
                ("Audio", "stinger only".to_owned()),
                ("Fallback", "fade".to_owned()),
            ]
        );
        assert_eq!(
            stinger_details(en, &view, 4, 30),
            [
                ("Cut point", "15 fr (default)".to_owned()),
                ("Preload", "yes (default)".to_owned()),
                ("Audio", "mixed with Program (default)".to_owned()),
                ("Fallback", "cut (default)".to_owned()),
            ]
        );
    }
}
