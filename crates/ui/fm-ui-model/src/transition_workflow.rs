//! Transition naming and manual-transition presentation helpers.
//!
//! Every surface takes transition words from one table, and the manual
//! T-bar summary/position wording lives beside it so any shell presents the
//! same names and routes.

use fm_protocol::{
    AutoTransitionKind, ManualTransitionKind, ManualTransitionPosition, OverlayTransitionKind,
    TransitionFavoriteEffect,
};
use fm_types::InputId;

use crate::ManualTransitionStatus;
use crate::i18n::{Arg, Locale, Msg};

/// The display names of one transition: `short` on console keys, where
/// width is scarce, and `name` (the full, localized name) in menus and
/// tooltips. Every surface takes its words from this one table, so a kind
/// reads the same in the column, MORE, the favourites' Assign menu, the
/// overlay picker, the Output menu, and the playlist.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransitionName {
    pub short: Msg,
    pub name: Msg,
}

const fn names(short: Msg, name: Msg) -> TransitionName {
    TransitionName { short, name }
}

/// The names of Cut.
pub const CUT_NAME: TransitionName = names(Msg::CutKey, Msg::TransitionCut);

/// The names of an automatic mix.
#[must_use]
pub const fn mix_name(kind: AutoTransitionKind) -> TransitionName {
    match kind {
        AutoTransitionKind::Fade => names(Msg::FadeKey, Msg::TransitionFade),
        AutoTransitionKind::AlphaFade => names(Msg::AlphaKey, Msg::TransitionAlphaFade),
        AutoTransitionKind::Wipe => names(Msg::WipeKey, Msg::TransitionWipe),
        AutoTransitionKind::VerticalWipe => {
            names(Msg::VerticalWipeKey, Msg::TransitionVerticalWipe)
        }
        AutoTransitionKind::Slide => names(Msg::SlideKey, Msg::TransitionSlide),
        AutoTransitionKind::VerticalSlide => {
            names(Msg::VerticalSlideKey, Msg::TransitionVerticalSlide)
        }
        AutoTransitionKind::Zoom => names(Msg::ZoomKey, Msg::TransitionZoom),
        AutoTransitionKind::Fly => names(Msg::FlyKey, Msg::TransitionFly),
        AutoTransitionKind::FlyRotate => names(Msg::FlyRotateKey, Msg::TransitionFlyTurn),
        AutoTransitionKind::Cube => names(Msg::CubeKey, Msg::TransitionCube),
        AutoTransitionKind::CubeZoom => names(Msg::CubeZoomKey, Msg::TransitionCubeZoom),
        AutoTransitionKind::CrossZoom => names(Msg::CrossZoomKey, Msg::TransitionCrossZoom),
        AutoTransitionKind::Merge => names(Msg::MergeKey, Msg::TransitionMerge),
    }
}

/// The names of an overlay channel transition: Cut, or the mix of the
/// same motion.
#[must_use]
pub const fn overlay_name(kind: OverlayTransitionKind) -> TransitionName {
    match kind {
        OverlayTransitionKind::Cut => CUT_NAME,
        OverlayTransitionKind::Fade => mix_name(AutoTransitionKind::Fade),
        OverlayTransitionKind::Wipe => mix_name(AutoTransitionKind::Wipe),
        OverlayTransitionKind::VerticalWipe => mix_name(AutoTransitionKind::VerticalWipe),
        OverlayTransitionKind::Slide => mix_name(AutoTransitionKind::Slide),
        OverlayTransitionKind::VerticalSlide => mix_name(AutoTransitionKind::VerticalSlide),
        OverlayTransitionKind::Zoom => mix_name(AutoTransitionKind::Zoom),
        OverlayTransitionKind::Fly => mix_name(AutoTransitionKind::Fly),
        OverlayTransitionKind::FlyRotate => mix_name(AutoTransitionKind::FlyRotate),
        OverlayTransitionKind::Cube => mix_name(AutoTransitionKind::Cube),
        OverlayTransitionKind::CubeZoom => mix_name(AutoTransitionKind::CubeZoom),
        OverlayTransitionKind::CrossZoom => mix_name(AutoTransitionKind::CrossZoom),
        OverlayTransitionKind::Merge => mix_name(AutoTransitionKind::Merge),
    }
}

/// The effect a manual (T-bar) transition kind draws: its mix, or its
/// Stinger slot.
#[must_use]
pub const fn manual_effect(kind: ManualTransitionKind) -> TransitionFavoriteEffect {
    match (kind, kind.mix()) {
        (_, Some(mix)) => TransitionFavoriteEffect::Mix(mix),
        (ManualTransitionKind::Stinger { slot, .. }, None) => {
            TransitionFavoriteEffect::Stinger(slot)
        }
        (_, None) => TransitionFavoriteEffect::Cut,
    }
}

/// The manual (T-bar) form of a transition effect: a mix, or a Stinger
/// whose clip spans `duration_frames`; Cut has none.
#[must_use]
pub const fn manual_kind_for(
    effect: TransitionFavoriteEffect,
    duration_frames: u32,
) -> Option<ManualTransitionKind> {
    match effect {
        TransitionFavoriteEffect::Cut => None,
        TransitionFavoriteEffect::Mix(kind) => Some(ManualTransitionKind::from_mix(kind)),
        TransitionFavoriteEffect::Stinger(slot) => Some(ManualTransitionKind::Stinger {
            slot,
            duration_frames,
        }),
    }
}

/// The step `PgUp` and `PgDn` move an active T-bar by, in basis points.
pub const T_BAR_KEY_STEP_BASIS_POINTS: i32 = 1_000;

/// The key label of a favourite's effect (`CUBE ZOOM`, `STING 1`).
#[must_use]
pub fn effect_short(l: Locale, effect: TransitionFavoriteEffect) -> String {
    effect_text(l, effect, |names| names.short, Msg::StingerFavoriteKey)
}

/// The full name of a favourite's effect for menus and tooltips (`Cube
/// zoom`, `Stinger S1`).
#[must_use]
pub fn effect_name(l: Locale, effect: TransitionFavoriteEffect) -> String {
    effect_text(l, effect, |names| names.name, Msg::TransitionStinger)
}

fn effect_text(
    l: Locale,
    effect: TransitionFavoriteEffect,
    pick: fn(TransitionName) -> Msg,
    stinger: Msg,
) -> String {
    match effect {
        TransitionFavoriteEffect::Cut => l.text(pick(CUT_NAME)).to_owned(),
        TransitionFavoriteEffect::Mix(kind) => l.text(pick(mix_name(kind))).to_owned(),
        TransitionFavoriteEffect::Stinger(slot) => {
            l.format(stinger, &[("slot", Arg::from(u32::from(slot.number())))])
        }
    }
}

/// A manual kind's key label (`WIPE`, `ALPHA FADE`, `STING 2`).
#[must_use]
pub fn manual_kind_text(l: Locale, kind: ManualTransitionKind) -> String {
    match manual_effect(kind) {
        TransitionFavoriteEffect::Mix(AutoTransitionKind::AlphaFade) => {
            l.text(Msg::AlphaFadeKind).to_owned()
        }
        effect => effect_short(l, effect),
    }
}

/// A compact summary of the desired/realized manual transition state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManualSummary {
    /// The desired transition kind in the console language, or `None`
    /// while no manual transition is desired.
    pub kind: Option<String>,
    /// Source and destination input names of the desired transition.
    pub route: Option<(String, String)>,
    /// Desired lever travel in whole percent (0 = start, 100 = end).
    pub percent: u16,
    /// Whether the last realized state matches the desired state.
    pub confirmed: bool,
}

/// Input names, in project order, used to label manual-transition routes.
#[derive(Clone, Copy)]
pub struct InputNames<'a> {
    pub locale: Locale,
    pub inputs: &'a [InputId],
    pub names: &'a [String],
}

impl InputNames<'_> {
    fn name(self, input: InputId) -> String {
        self.inputs
            .iter()
            .position(|candidate| *candidate == input)
            .and_then(|index| self.names.get(index).cloned())
            .unwrap_or_else(|| {
                self.locale.format(
                    Msg::InputFallbackName,
                    &[("input", Arg::Str(&input.to_string()))],
                )
            })
    }
}

/// The summary of the desired and realized manual transition states.
#[must_use]
pub fn manual_summary(
    desired: ManualTransitionStatus,
    realized: ManualTransitionStatus,
    names: InputNames<'_>,
) -> ManualSummary {
    // The interval start is bookkeeping for reversal, not operator state.
    let confirmed = match (desired, realized) {
        (ManualTransitionStatus::Inactive, ManualTransitionStatus::Inactive) => true,
        (ManualTransitionStatus::Active(desired), ManualTransitionStatus::Active(realized)) => {
            desired.kind == realized.kind
                && desired.from == realized.from
                && desired.to == realized.to
                && desired.position == realized.position
        }
        _ => false,
    };
    match desired {
        ManualTransitionStatus::Inactive => ManualSummary {
            kind: None,
            route: None,
            percent: 0,
            confirmed,
        },
        ManualTransitionStatus::Active(state) => ManualSummary {
            kind: Some(manual_kind_text(names.locale, state.kind)),
            route: Some((names.name(state.from), names.name(state.to))),
            percent: state.position.basis_points() / 100,
            confirmed,
        },
    }
}

/// The manual start keys in console order, joined for hint text
/// (`FADE · WIPE · SLIDE · ALPHA`).
#[must_use]
pub fn manual_start_keys(l: Locale, alpha_fade_exposed: bool, separator: &str) -> String {
    let mut keys = vec![
        l.text(Msg::FadeKey),
        l.text(Msg::WipeKey),
        l.text(Msg::SlideKey),
    ];
    if alpha_fade_exposed {
        keys.push(l.text(Msg::AlphaKey));
    }
    keys.join(separator)
}

/// The operator status line of a manual transition: inactive, or its kind,
/// route, and basis-point position.
#[must_use]
pub fn manual_transition_label(l: Locale, status: ManualTransitionStatus) -> String {
    match status {
        ManualTransitionStatus::Inactive => l.text(Msg::ManualInactive).to_owned(),
        ManualTransitionStatus::Active(state) => l.format(
            Msg::ManualStateActive,
            &[
                ("kind", Arg::Str(&manual_kind_text(l, state.kind))),
                ("from", Arg::Str(&state.from.to_string())),
                ("to", Arg::Str(&state.to.to_string())),
                (
                    "position",
                    Arg::Plain(u64::from(state.position.basis_points())),
                ),
            ],
        ),
    }
}

/// Converts a T-bar travel fraction (0 = start, 1 = end) to a position.
#[must_use]
pub fn t_bar_position(fraction: f32) -> ManualTransitionPosition {
    let max = f32::from(ManualTransitionPosition::MAX);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0..=MAX
    let basis_points = (fraction.clamp(0.0, 1.0) * max).round() as u16;
    ManualTransitionPosition::new(basis_points).unwrap_or(ManualTransitionPosition::START)
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::WireStingerSlotId;

    use super::*;
    use crate::ActiveManualTransition;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn active(position: u16) -> ManualTransitionStatus {
        active_from(position, 0)
    }

    fn active_from(position: u16, interval_start: u16) -> ManualTransitionStatus {
        ManualTransitionStatus::Active(ActiveManualTransition {
            kind: ManualTransitionKind::Slide,
            from: input(1),
            to: input(9),
            interval_start: ManualTransitionPosition::new(interval_start).unwrap(),
            position: ManualTransitionPosition::new(position).unwrap(),
        })
    }

    #[test]
    fn names_cover_every_mix_and_overlay_kind() {
        for kind in AutoTransitionKind::ALL {
            assert_ne!(mix_name(kind).short.en(), "");
            assert_ne!(mix_name(kind).name.en(), "");
        }
        for kind in OverlayTransitionKind::ALL {
            assert_ne!(overlay_name(kind).short.en(), "");
            assert_ne!(overlay_name(kind).name.en(), "");
        }
        assert_eq!(overlay_name(OverlayTransitionKind::Cut), CUT_NAME);
        assert_eq!(
            overlay_name(OverlayTransitionKind::Fade),
            mix_name(AutoTransitionKind::Fade)
        );
        assert_eq!(
            effect_short(Locale::ENGLISH, TransitionFavoriteEffect::Cut),
            "CUT"
        );
        assert_eq!(
            effect_name(
                Locale::ENGLISH,
                TransitionFavoriteEffect::Mix(AutoTransitionKind::Fade)
            ),
            "Fade"
        );
        let slot = WireStingerSlotId::new(2).unwrap();
        assert_eq!(manual_kind_for(TransitionFavoriteEffect::Cut, 30), None);
        assert_eq!(
            manual_kind_for(TransitionFavoriteEffect::Stinger(slot), 45),
            Some(ManualTransitionKind::Stinger {
                slot,
                duration_frames: 45
            })
        );
        for mix in AutoTransitionKind::ALL {
            let kind = manual_kind_for(TransitionFavoriteEffect::Mix(mix), 30).unwrap();
            assert_eq!(manual_effect(kind), TransitionFavoriteEffect::Mix(mix));
        }
        assert_eq!(
            manual_kind_text(
                Locale::ENGLISH,
                ManualTransitionKind::Stinger {
                    slot,
                    duration_frames: 45
                }
            ),
            "STING 2"
        );
        assert_eq!(
            manual_kind_text(Locale::ENGLISH, ManualTransitionKind::AlphaFade),
            "ALPHA FADE"
        );
    }

    #[test]
    fn manual_summary_names_the_route_travel_and_confirmation() {
        let inputs = [input(1), input(2)];
        let names = ["Camera 1".to_owned(), "Camera 2".to_owned()];
        let names = InputNames {
            locale: Locale::ENGLISH,
            inputs: &inputs,
            names: &names,
        };
        let idle = ManualTransitionStatus::Inactive;
        assert_eq!(
            manual_summary(idle, idle, names),
            ManualSummary {
                kind: None,
                route: None,
                percent: 0,
                confirmed: true,
            }
        );
        let summary = manual_summary(active(4_750), active(4_750), names);
        assert_eq!(summary.kind.as_deref(), Some("SLIDE"));
        assert_eq!(
            summary.route,
            Some(("Camera 1".to_owned(), "Input 9".to_owned()))
        );
        assert_eq!(summary.percent, 47);
        assert!(summary.confirmed);
        // Desired ahead of realized: the card reports it as unconfirmed.
        assert!(!manual_summary(active(10_000), active(4_750), names).confirmed);
        assert_eq!(manual_summary(active(10_000), idle, names).percent, 100);
        assert!(!manual_summary(idle, active(4_750), names).confirmed);
        // Only operator-visible fields decide confirmation.
        assert!(manual_summary(active(4_750), active_from(4_750, 8_000), names).confirmed);
    }

    #[test]
    fn t_bar_fraction_and_labels_read_operator_state() {
        assert_eq!(t_bar_position(0.0), ManualTransitionPosition::START);
        assert_eq!(t_bar_position(-1.0), ManualTransitionPosition::START);
        assert_eq!(t_bar_position(1.0), ManualTransitionPosition::END);
        assert_eq!(t_bar_position(7.0), ManualTransitionPosition::END);
        assert_eq!(t_bar_position(0.25).basis_points(), 2_500);
        let active = ManualTransitionStatus::Active(ActiveManualTransition {
            kind: ManualTransitionKind::Wipe,
            from: input(1),
            to: input(2),
            interval_start: ManualTransitionPosition::START,
            position: ManualTransitionPosition::new(2_500).unwrap(),
        });
        assert_eq!(
            manual_transition_label(Locale::ENGLISH, active),
            "WIPE 1->2 @ 2500 BP"
        );
        assert_eq!(
            manual_transition_label(Locale::ENGLISH, ManualTransitionStatus::Inactive),
            "INACTIVE"
        );
    }
}
