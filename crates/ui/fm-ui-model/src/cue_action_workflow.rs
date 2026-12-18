//! Toolkit-free cue action kinds and fresh-action construction.
//!
//! The action-kind picker round-trips wire actions and labels, and creating
//! a new action resolves the show's first input, title, field, stream target
//! or script. Toolkits draw the picker and own the list editing.

use fm_protocol::{
    CueGain, CueMute, PagedNavigation, TitleFieldValue, TransitionFavoriteEffect, WireCueAction,
    WireCueMediaOperation, WireInputId, WireInputTarget, WireOverlayChannelId, WireRecorderSlot,
    WireStreamTargetId,
};
use fm_types::InputId;

use crate::i18n::Msg;
use crate::{ClientView, ProjectState};

/// What an action does: the kind picker's choices.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActionKind {
    Preview,
    Take,
    OverlayOn,
    OverlayOff,
    TitleOn,
    TitleText,
    TitleNumber,
    TitleOff,
    FadeToBlack,
    PlaylistStart,
    PlaylistStop,
    AudioGain,
    AudioMute,
    Record,
    Stream,
    MediaPlay,
    MediaPause,
    MediaSeek,
    MediaRestart,
    SlideNext,
    SlidePrevious,
    SlideFirst,
    SlideLast,
    SlideGoto,
    Wait,
    Delay,
    RunScript,
    Clock,
}

impl ActionKind {
    pub const ALL: [Self; 28] = [
        Self::Preview,
        Self::Take,
        Self::OverlayOn,
        Self::OverlayOff,
        Self::TitleOn,
        Self::TitleText,
        Self::TitleNumber,
        Self::TitleOff,
        Self::FadeToBlack,
        Self::PlaylistStart,
        Self::PlaylistStop,
        Self::AudioGain,
        Self::AudioMute,
        Self::Record,
        Self::Stream,
        Self::MediaPlay,
        Self::MediaPause,
        Self::MediaSeek,
        Self::MediaRestart,
        Self::SlideNext,
        Self::SlidePrevious,
        Self::SlideFirst,
        Self::SlideLast,
        Self::SlideGoto,
        Self::Wait,
        Self::Delay,
        Self::RunScript,
        Self::Clock,
    ];

    #[must_use]
    pub const fn of(action: &WireCueAction) -> Self {
        match action {
            WireCueAction::Preview { .. } => Self::Preview,
            WireCueAction::Take { .. } => Self::Take,
            WireCueAction::OverlayOn { .. } => Self::OverlayOn,
            WireCueAction::OverlayOff { .. } => Self::OverlayOff,
            WireCueAction::TitleOn { .. } => Self::TitleOn,
            WireCueAction::TitleText { .. } | WireCueAction::TitleHidden { number: false, .. } => {
                Self::TitleText
            }
            WireCueAction::TitleNumber { .. } | WireCueAction::TitleHidden { number: true, .. } => {
                Self::TitleNumber
            }
            WireCueAction::TitleOff { .. } => Self::TitleOff,
            WireCueAction::FadeToBlack { .. } => Self::FadeToBlack,
            WireCueAction::PlaylistStart => Self::PlaylistStart,
            WireCueAction::PlaylistStop => Self::PlaylistStop,
            WireCueAction::AudioGain { .. } => Self::AudioGain,
            WireCueAction::AudioMute { .. } => Self::AudioMute,
            WireCueAction::Record { .. } => Self::Record,
            WireCueAction::Stream { .. } => Self::Stream,
            WireCueAction::Media { operation, .. } => match operation {
                WireCueMediaOperation::Play => Self::MediaPlay,
                WireCueMediaOperation::Pause => Self::MediaPause,
                WireCueMediaOperation::Seek { .. } => Self::MediaSeek,
                WireCueMediaOperation::Restart => Self::MediaRestart,
            },
            WireCueAction::Page { navigation, .. } => match navigation {
                PagedNavigation::Next => Self::SlideNext,
                PagedNavigation::Previous => Self::SlidePrevious,
                PagedNavigation::First => Self::SlideFirst,
                PagedNavigation::Last => Self::SlideLast,
                PagedNavigation::Goto(_) => Self::SlideGoto,
            },
            WireCueAction::Wait { .. } => Self::Wait,
            WireCueAction::Delay { .. } => Self::Delay,
            WireCueAction::RunScript { .. } => Self::RunScript,
            WireCueAction::Clock { .. } => Self::Clock,
        }
    }

    /// The kind's catalog label (English; drawing translates it).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Preview => Msg::PanelPreview.en(),
            Self::Take => Msg::TitleOpTake.en(),
            Self::OverlayOn => Msg::CueActOverlayOn.en(),
            Self::OverlayOff => Msg::CueActOverlayOff.en(),
            Self::TitleOn => Msg::CueActTitleOn.en(),
            Self::TitleText => Msg::CueActTitleText.en(),
            Self::TitleNumber => Msg::CueActTitleNumber.en(),
            Self::TitleOff => Msg::CueActTitleOff.en(),
            Self::FadeToBlack => Msg::FadeToBlack.en(),
            Self::PlaylistStart => Msg::CueActPlaylistStart.en(),
            Self::PlaylistStop => Msg::CueActPlaylistStop.en(),
            Self::AudioGain => Msg::CueActGain.en(),
            Self::AudioMute => Msg::CueActMute.en(),
            Self::Record => Msg::CueActRecord.en(),
            Self::Stream => Msg::CueActStream.en(),
            Self::MediaPlay => Msg::CueActMediaPlay.en(),
            Self::MediaPause => Msg::CueActMediaPause.en(),
            Self::MediaSeek => Msg::CueActMediaSeek.en(),
            Self::MediaRestart => Msg::CueActMediaRestart.en(),
            Self::SlideNext => Msg::CueActSlideNext.en(),
            Self::SlidePrevious => Msg::CueActSlidePrevious.en(),
            Self::SlideFirst => Msg::CueActSlideFirst.en(),
            Self::SlideLast => Msg::CueActSlideLast.en(),
            Self::SlideGoto => Msg::CueActSlideGoto.en(),
            Self::Wait => Msg::CueActWait.en(),
            Self::Delay => Msg::CueActDelay.en(),
            Self::RunScript => Msg::CueActRunScript.en(),
            Self::Clock => Msg::CueActClock.en(),
        }
    }

    /// A fresh action of this kind naming the show's first input, title,
    /// field, stream target, or script, or `None` when the show has none to
    /// name.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn default_action(
        self,
        view: &ClientView,
        project: &ProjectState,
    ) -> Option<WireCueAction> {
        let fixed = |input: InputId| WireInputTarget::Fixed(WireInputId::from_domain(input));
        let input = || view.inputs.first().copied().map(fixed);
        let title = || project.titles().first();
        let media = || media_inputs(view, project).first().copied().map(fixed);
        let transport = |operation| {
            Some(WireCueAction::Media {
                input: media()?,
                operation,
            })
        };
        let page = |navigation| {
            Some(WireCueAction::Page {
                input: paged_inputs(view, project).first().copied().map(fixed)?,
                navigation,
            })
        };
        let channel = WireOverlayChannelId::new(1)?;
        Some(match self {
            Self::Preview => WireCueAction::Preview { input: input()? },
            Self::Take => WireCueAction::Take {
                input: None,
                effect: TransitionFavoriteEffect::Cut,
                duration_frames: 0,
            },
            Self::OverlayOn => WireCueAction::OverlayOn {
                channel,
                input: input()?,
            },
            Self::OverlayOff => WireCueAction::OverlayOff { channel },
            Self::TitleOn => WireCueAction::TitleOn {
                input: fixed(title()?.input),
                channel,
            },
            Self::TitleText => {
                let title = title()?;
                WireCueAction::TitleText {
                    input: fixed(title.input),
                    field: title.fields.first()?.field,
                    text: String::new(),
                }
            }
            // A data update: the first title with a number field (or a text
            // field, which may hold a whole number) steps it by one.
            Self::TitleNumber => {
                let (input, field) = project.titles().iter().find_map(|title| {
                    let field = title
                        .fields
                        .iter()
                        .find(|field| matches!(field.value, TitleFieldValue::Number(_)))
                        .or_else(|| title.fields.iter().find(|field| number_field(&field.value)))?;
                    Some((title.input, field.field))
                })?;
                WireCueAction::TitleNumber {
                    input: fixed(input),
                    field,
                    add: true,
                    value: 1,
                }
            }
            Self::TitleOff => WireCueAction::TitleOff {
                input: fixed(title()?.input),
            },
            Self::FadeToBlack => WireCueAction::FadeToBlack {
                active: true,
                duration_frames: 25,
            },
            Self::PlaylistStart => WireCueAction::PlaylistStart,
            Self::PlaylistStop => WireCueAction::PlaylistStop,
            Self::AudioGain => WireCueAction::AudioGain {
                input: input()?,
                gain: CueGain::Set(0),
            },
            Self::AudioMute => WireCueAction::AudioMute {
                input: input()?,
                mute: CueMute::Set(true),
            },
            Self::Record => WireCueAction::Record {
                recorder: WireRecorderSlot::new(1)?,
                start: true,
            },
            Self::Stream => WireCueAction::Stream {
                target: WireStreamTargetId::new(view.streams.first()?.target),
                start: true,
            },
            Self::MediaPlay => transport(WireCueMediaOperation::Play)?,
            Self::MediaPause => transport(WireCueMediaOperation::Pause)?,
            Self::MediaSeek => transport(WireCueMediaOperation::Seek { frame: 0 })?,
            Self::MediaRestart => transport(WireCueMediaOperation::Restart)?,
            Self::SlideNext => page(PagedNavigation::Next)?,
            Self::SlidePrevious => page(PagedNavigation::Previous)?,
            Self::SlideFirst => page(PagedNavigation::First)?,
            Self::SlideLast => page(PagedNavigation::Last)?,
            Self::SlideGoto => page(PagedNavigation::Goto(0))?,
            Self::Wait => WireCueAction::Wait { frames: 25 },
            Self::Delay => WireCueAction::Delay { millis: 1_000 },
            Self::RunScript => WireCueAction::RunScript {
                script: project.scripts().first()?.id,
            },
            Self::Clock => WireCueAction::Clock {
                name: project.production_clocks().first()?.clone(),
                operation: fm_protocol::WireCueClockOperation::Start,
            },
        })
    }
}

/// Whether a title field of this value can take a number update: a number
/// or a text field (Protocol 2.65).
#[must_use]
pub const fn number_field(value: &TitleFieldValue) -> bool {
    matches!(value, TitleFieldValue::Number(_) | TitleFieldValue::Text(_))
}

/// The show's media inputs, in input order: the media actions' choices.
/// The show's slideshow inputs, in show order (IN-009).
/// The inputs a page action steps: slideshows (IN-009) and documents
/// (IN-014).
#[must_use]
pub fn paged_inputs(view: &ClientView, project: &ProjectState) -> Vec<InputId> {
    view.inputs
        .iter()
        .copied()
        .filter(|input| {
            project.paged_status(*input).is_some()
                || view.still_input(*input).is_some_and(|still| {
                    matches!(still.source, fm_protocol::WireStillSource::Slideshow(_))
                })
        })
        .collect()
}

#[must_use]
pub fn media_inputs(view: &ClientView, project: &ProjectState) -> Vec<InputId> {
    view.inputs
        .iter()
        .copied()
        .filter(|input| project.media_status(*input).is_some())
        .collect()
}

#[cfg(test)]
mod tests {
    use fm_protocol::{WireCueAction, WireCueMediaOperation, WireInputId};

    use super::*;

    #[test]
    fn every_action_kind_round_trips_its_kind_and_has_a_label() {
        for kind in ActionKind::ALL {
            assert_ne!(kind.label(), "");
        }
        assert_eq!(
            ActionKind::of(&WireCueAction::Wait { frames: 3 }),
            ActionKind::Wait
        );
        assert_eq!(
            ActionKind::of(&WireCueAction::PlaylistStop),
            ActionKind::PlaylistStop
        );
        assert_eq!(
            ActionKind::of(&WireCueAction::Delay { millis: 40 }),
            ActionKind::Delay
        );
        assert_eq!(
            ActionKind::of(&WireCueAction::RunScript { script: 2 }),
            ActionKind::RunScript
        );
        let clip = WireInputId::new(core::num::NonZeroU128::new(4).unwrap());
        for (operation, kind) in [
            (WireCueMediaOperation::Play, ActionKind::MediaPlay),
            (WireCueMediaOperation::Pause, ActionKind::MediaPause),
            (
                WireCueMediaOperation::Seek { frame: 9 },
                ActionKind::MediaSeek,
            ),
            (WireCueMediaOperation::Restart, ActionKind::MediaRestart),
        ] {
            assert_eq!(
                ActionKind::of(&WireCueAction::Media {
                    input: fm_types::InputTarget::Fixed(clip),
                    operation
                }),
                kind
            );
        }
    }
}
