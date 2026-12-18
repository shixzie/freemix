//! Cue-list note and label presentation.
//!
//! The armed-GO countdown/late note, dynamic target labels, their hovers,
//! and the action-count label are pure formatting helpers shared by shells.

use fm_protocol::{
    CueFaultStatus, CueGain, CueMute, WireCue, WireInputId, WireInputTarget, WireTargetBindings,
};
use fm_types::FrameRate;

use crate::ClientView;
use crate::cue_workflow::CueRole;
use crate::health_presentation::HealthTone;
use crate::i18n::{Arg, Locale, Msg};
use crate::monitor_presentation::{fallback_input_name, input_name};
use crate::playlist_workflow::nominal_fps;
use crate::production_clock_workflow::format_utc_clock;
use crate::script_presentation::fault_detail_text;

/// Whole seconds in `frames` at `rate`, rounded up, so a countdown reads
/// 0:00 only once the frame is due.
#[must_use]
pub fn whole_seconds(frames: u64, rate: FrameRate) -> u64 {
    let numerator = u128::from(rate.numerator()).max(1);
    let seconds = (u128::from(frames) * u128::from(rate.denominator())).div_ceil(numerator);
    u64::try_from(seconds).unwrap_or(u64::MAX)
}

/// A countdown or lateness as `M:SS`, or `H:MM:SS` from an hour.
#[must_use]
pub fn clock_span(seconds: u64) -> String {
    if seconds >= 3_600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3_600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

/// The armed GO's note, and whether it is late. Before the due frame it
/// counts down to the UTC wall-clock time the cue fires at; once due it
/// says the cue waits for the server; more than a second past due (this
/// console's estimate runs ahead of the server's clock, or the server
/// stalled) it says how late. It never counts below zero. `now_frame`
/// is the estimated engine frame (`None` before a cue frame arrived: the
/// due frame is all there is), `wall_now` UTC seconds since the epoch.
#[must_use]
pub fn armed_note(
    l: Locale,
    name: &str,
    due_frame: u64,
    now_frame: Option<u64>,
    rate: FrameRate,
    wall_now: u64,
) -> (String, bool) {
    let Some(now_frame) = now_frame else {
        let frame = due_frame.to_string();
        let note = l.format(
            Msg::CueArmedFrameNote,
            &[("name", Arg::Str(name)), ("frame", Arg::Str(&frame))],
        );
        return (note, false);
    };
    if now_frame < due_frame {
        let seconds = whole_seconds(due_frame - now_frame, rate);
        let time = clock_span(seconds);
        let clock = format_utc_clock(l, wall_now.saturating_add(seconds));
        let note = l.format(
            Msg::CueArmedNote,
            &[
                ("name", Arg::Str(name)),
                ("time", Arg::Str(&time)),
                ("clock", Arg::Str(&clock)),
            ],
        );
        return (note, false);
    }
    let late = now_frame - due_frame;
    if late <= nominal_fps(rate) {
        let note = l.format(Msg::CueArmedDueNote, &[("name", Arg::Str(name))]);
        return (note, false);
    }
    let late_seconds =
        u128::from(late) * u128::from(rate.denominator()) / u128::from(rate.numerator()).max(1);
    let time = clock_span(u64::try_from(late_seconds).unwrap_or(u64::MAX));
    let note = l.format(
        Msg::CueArmedOverdueNote,
        &[("name", Arg::Str(name)), ("time", Arg::Str(&time))],
    );
    (note, true)
}

/// A dynamic target's name (RC-004): the input on Preview, on Program,
/// or selected on this console.
#[must_use]
pub fn target_name(l: Locale, target: WireInputTarget) -> String {
    match target {
        WireInputTarget::Preview => l.text(Msg::CueTargetPreview).to_owned(),
        WireInputTarget::Program => l.text(Msg::CueTargetProgram).to_owned(),
        WireInputTarget::Selected => l.text(Msg::CueTargetSelected).to_owned(),
        WireInputTarget::Fixed(input) => input.to_string(),
    }
}

/// The hover help of a dynamic target's choice (RC-004).
#[must_use]
pub const fn target_hover(target: WireInputTarget) -> Option<Msg> {
    match target {
        WireInputTarget::Preview => Some(Msg::CueTargetPreviewHover),
        WireInputTarget::Program => Some(Msg::CueTargetProgramHover),
        WireInputTarget::Selected => Some(Msg::CueTargetSelectedHover),
        WireInputTarget::Fixed(_) => None,
    }
}

/// The note under a list whose deferred action was refused: which cue
/// stopped (by name, from `cues`) and where, and, since Protocol 2.63,
/// what the server refused it with.
#[must_use]
pub fn fault_note(
    l: Locale,
    view: Option<&ClientView>,
    cues: &[WireCue],
    fault: &CueFaultStatus,
) -> String {
    let cue = cues
        .iter()
        .find(|cue| cue.id == fault.cue)
        .map_or_else(|| fault.cue.to_string(), |cue| cue.name.clone());
    let action = (u32::from(fault.action) + 1).to_string();
    let mut text = l.format(
        Msg::CueFaultNote,
        &[("cue", Arg::Str(&cue)), ("action", Arg::Str(&action))],
    );
    text.push(' ');
    text.push_str(&fault_detail_text(l, view, &fault.detail));
    text
}

/// The inputs a run (or an armed GO) bound its dynamic targets to
/// (Protocol 2.89, RC-004), under `note`'s `{preview}`, `{program}`, and
/// `{selected}`; an unbound role reads "none".
#[must_use]
pub fn bound_note(
    l: Locale,
    view: Option<&ClientView>,
    note: Msg,
    targets: &WireTargetBindings,
) -> String {
    let name = |input: Option<WireInputId>| match (input, view) {
        (None, _) => l.text(Msg::CueBoundNone).to_owned(),
        (Some(input), Some(view)) => {
            input_name(l, &view.inputs, &view.input_names, input.to_domain())
        }
        (Some(input), None) => fallback_input_name(l, input.to_domain()),
    };
    let (preview, program, selected) = (
        name(targets.preview),
        name(targets.program),
        name(targets.selected),
    );
    l.format(
        note,
        &[
            ("preview", Arg::Str(&preview)),
            ("program", Arg::Str(&program)),
            ("selected", Arg::Str(&selected)),
        ],
    )
}

/// A cue's chip label and tone for its run role.
#[must_use]
pub const fn role_chip(role: CueRole) -> (Msg, HealthTone) {
    match role {
        CueRole::Idle => (Msg::CueStateNotPlayed, HealthTone::Idle),
        CueRole::Live => (Msg::Live, HealthTone::OnAir),
        CueRole::Standby => (Msg::CueStateStandby, HealthTone::Ready),
        CueRole::Waiting => (Msg::MediaStateWaiting, HealthTone::Pending),
        CueRole::Armed => (Msg::PlaylistStateArmed, HealthTone::Pending),
        CueRole::Played => (Msg::CueStatePlayed, HealthTone::Idle),
        CueRole::Fault => (Msg::CueStateFault, HealthTone::Fault),
    }
}

/// The label of a gain action's mode (RC-004 dynamic values).
#[must_use]
pub const fn gain_mode_label(gain: CueGain) -> Msg {
    match gain {
        CueGain::Set(_) => Msg::CueGainSet,
        CueGain::Step(_) => Msg::CueGainStep,
        CueGain::Fired { .. } => Msg::CueGainFired,
    }
}

/// The label of a mute action's mode (toggle since RC-004 dynamic values).
#[must_use]
pub const fn mute_mode_label(mute: CueMute) -> Msg {
    match mute {
        CueMute::Set(true) => Msg::CueMuteOn,
        CueMute::Set(false) => Msg::CueMuteOff,
        CueMute::Toggle => Msg::CueMuteToggle,
    }
}

/// The action-count key's label: "16 actions", after room for the
/// disclosure triangle the key paints.
#[must_use]
pub fn count_label(l: Locale, count: usize) -> String {
    let count = l.format(
        Msg::ScriptActionCount,
        &[(
            "count",
            Arg::Count(u64::try_from(count).unwrap_or(u64::MAX)),
        )],
    );
    format!("    {count}")
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::WireInputId;
    use fm_types::InputId;

    use super::*;
    use crate::i18n::Language;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn wire(value: u128) -> WireInputId {
        WireInputId::from_domain(input(value))
    }

    #[test]
    fn the_armed_note_never_shows_a_negative_countdown() {
        let rate = FrameRate::new(25, 1).unwrap();
        let en = Locale::ENGLISH;
        let wall = 20 * 3_600 + 22 * 60 + 21;
        assert_eq!(
            armed_note(en, "Guest", 900, Some(100), rate, wall),
            (
                "Armed: \"Guest\" fires in 0:32, at 20:22:53 UTC".to_owned(),
                false
            )
        );
        // A part second rounds up: 0:00 is never shown.
        assert_eq!(
            armed_note(en, "Guest", 900, Some(899), rate, wall).0,
            "Armed: \"Guest\" fires in 0:01, at 20:22:22 UTC"
        );
        for now in [900, 925] {
            assert_eq!(
                armed_note(en, "Guest", 900, Some(now), rate, wall),
                (
                    "Armed: \"Guest\" is due now; waiting for the server to fire it".to_owned(),
                    false
                )
            );
        }
        assert_eq!(
            armed_note(en, "Guest", 900, Some(1_000), rate, wall),
            (
                "Armed: \"Guest\" is 0:04 overdue; the server has not reported firing it yet"
                    .to_owned(),
                true
            )
        );
        assert_eq!(
            armed_note(en, "Guest", 900, Some(900 + 25 * 3_661), rate, wall).0,
            "Armed: \"Guest\" is 1:01:01 overdue; the server has not reported firing it yet"
        );
        assert_eq!(
            armed_note(en, "Guest", 900, None, rate, wall).0,
            "Armed: \"Guest\" fires on engine frame 900"
        );
        let es = Locale::new(Language::Spanish);
        assert_eq!(
            armed_note(es, "Guest", 900, Some(100), rate, wall).0,
            "Armado: «Guest» se dispara en 0:32, a las 20:22:53 UTC"
        );
        assert_eq!(whole_seconds(25, rate), 1);
        assert_eq!(clock_span(3_661), "1:01:01");
        assert_eq!(clock_span(61), "1:01");
    }

    #[test]
    fn target_and_action_count_labels_are_worded() {
        let l = Locale::ENGLISH;
        assert_eq!(
            target_name(l, WireInputTarget::Preview),
            l.text(Msg::CueTargetPreview)
        );
        assert_eq!(
            target_name(l, WireInputTarget::Program),
            l.text(Msg::CueTargetProgram)
        );
        assert_eq!(
            target_name(l, WireInputTarget::Selected),
            l.text(Msg::CueTargetSelected)
        );
        assert_eq!(
            target_name(l, WireInputTarget::Fixed(wire(3))),
            wire(3).to_string()
        );
        assert_eq!(
            target_hover(WireInputTarget::Preview),
            Some(Msg::CueTargetPreviewHover)
        );
        assert_eq!(target_hover(WireInputTarget::Fixed(wire(3))), None);
        assert_eq!(count_label(l, 1), "    1 action");
        assert_eq!(count_label(l, 16), "    16 actions");
    }
    #[test]
    fn bound_and_fault_notes_word_targets_and_refusals() {
        let wire = |value: u128| WireInputId::new(NonZeroU128::new(value).unwrap());
        let targets = WireTargetBindings {
            preview: Some(wire(2)),
            program: Some(wire(1)),
            selected: None,
        };
        assert_eq!(
            bound_note(Locale::ENGLISH, None, Msg::CueRunBoundNote, &targets),
            "Bound at GO: Preview Input 2 · Program Input 1 · Selected none bound"
        );
        assert_eq!(
            bound_note(Locale::ENGLISH, None, Msg::CueArmedBoundNote, &targets),
            "Armed GO bound: Preview Input 2 · Program Input 1 · Selected none bound"
        );
        let mut fault = CueFaultStatus {
            cue: 30,
            action: 1,
            detail: fm_protocol::FaultDetail {
                reason: Some(fm_protocol::RefusalReason::StingerRealizing { slot: 2 }),
                message: "Stinger slot 2 has not finished realizing".into(),
            },
        };
        let cues = [WireCue {
            id: 30,
            name: "Close".into(),
            auto_follow: false,
            actions: Vec::new(),
        }];
        assert_eq!(
            fault_note(Locale::ENGLISH, None, &cues, &fault),
            "Cue \"Close\" stopped at action 2. The server said: \
             Stinger 2 is still being prepared; try again in a moment."
        );
        assert!(fault_note(Locale::ENGLISH, None, &[], &fault).starts_with("Cue \"30\" stopped"));
        let spanish = Locale::new(Language::Spanish);
        let text = fault_note(spanish, None, &cues, &fault);
        assert!(
            text.contains("El Stinger 2 aún se está preparando"),
            "{text}"
        );
        fault.detail.reason = None;
        assert!(
            fault_note(Locale::ENGLISH, None, &cues, &fault)
                .ends_with("The server said: Stinger slot 2 has not finished realizing")
        );
    }

    #[test]
    fn cue_role_chips_and_gain_mute_mode_labels_are_worded() {
        for (role, msg, tone) in [
            (CueRole::Idle, Msg::CueStateNotPlayed, HealthTone::Idle),
            (CueRole::Live, Msg::Live, HealthTone::OnAir),
            (CueRole::Standby, Msg::CueStateStandby, HealthTone::Ready),
            (
                CueRole::Waiting,
                Msg::MediaStateWaiting,
                HealthTone::Pending,
            ),
            (CueRole::Armed, Msg::PlaylistStateArmed, HealthTone::Pending),
            (CueRole::Played, Msg::CueStatePlayed, HealthTone::Idle),
            (CueRole::Fault, Msg::CueStateFault, HealthTone::Fault),
        ] {
            assert_eq!(role_chip(role), (msg, tone), "{role:?}");
        }
        assert_eq!(gain_mode_label(CueGain::Set(0)), Msg::CueGainSet);
        assert_eq!(gain_mode_label(CueGain::Step(1)), Msg::CueGainStep);
        assert_eq!(
            gain_mode_label(CueGain::Fired {
                min: -60_000,
                max: 0
            }),
            Msg::CueGainFired
        );
        assert_eq!(mute_mode_label(CueMute::Set(true)), Msg::CueMuteOn);
        assert_eq!(mute_mode_label(CueMute::Set(false)), Msg::CueMuteOff);
        assert_eq!(mute_mode_label(CueMute::Toggle), Msg::CueMuteToggle);
    }
}
