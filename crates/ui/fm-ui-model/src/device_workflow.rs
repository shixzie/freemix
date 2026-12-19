//! Pure device and ingress binding workflow state.
//!
//! This module owns the toolkit-free device/ingress types shared by keyboard
//! profiles, MIDI and HID controllers, OSC ingress and project shortcuts:
//! binding specs and triggers, action/value resolution, typed refusals,
//! session permission gates via [`ControlGate`], controller feedback and lamp
//! state, portable OSC route/argument validation and the coalescing/order
//! policy. It never reads a window, parses platform events or dispatches a
//! command: callers translate platform input into these values, reduce them
//! against the gates and convert accepted intents into protocol payloads.
//!
//! The authority remains the source of truth for session permissions and
//! project edits. The gates here mirror the console's client-side gate order
//! (connection, synchronized view, permission, then transition in-flight) so
//! a renderer can disable a control and explain its refusal before sending it.

use core::num::NonZeroU32;
use std::collections::{BTreeMap, BTreeSet};

use fm_protocol::{
    AudioMixerOperation, AutoTransitionKind, CueGain, CueListStatus, FadeToBlackState, FireValue,
    MAX_CUE_ARM_MS, MAX_PAGED_PAGES, MAX_SHORTCUT_ACTIONS, MAX_SHORTCUT_OSC_BYTES, MAX_SHORTCUTS,
    ManualTransitionKind, ManualTransitionPosition, PagedNavigation, ReplaySpeed,
    ReplayStatusMessage, SHORTCUT_OSC_PREFIX, ScriptStatus, ShortcutSpec, ShortcutStatus,
    TransitionFavoriteEffect, TransitionFavoriteStatus, WireCueAction, WireInputId,
    WireShortcutAction, WireShortcutCueOperation, WireShortcutKey, WireStingerSlotId,
    WireTargetBindings, shortcut_name_is_valid, shortcut_osc_is_valid, validate_shortcut_spec,
};
use fm_types::InputId;

use crate::fade_to_black::{FadeToBlackGate, FadeToBlackIntent};
use crate::i18n::{Arg, Locale, Msg};
use crate::manual_transition::{ManualTransitionGate, ManualTransitionIntent};
use crate::scripts::{ScriptVerb, script_verbs};
use crate::switching::{ControlGate, ControlPermission, Refusal, SwitchingIntent};
use crate::{ClientView, ManualTransitionStatus};

/// Most MIDI bindings one console keeps.
pub const MAX_MIDI_BINDINGS: usize = 64;
/// Most HID bindings one console keeps.
pub const MAX_HID_BINDINGS: usize = 64;
/// Longest HID device name, in UTF-8 bytes.
pub const MAX_HID_DEVICE_BYTES: usize = 128;
/// Largest OS input count `/freemix/switcher/preview/<n>` reaches.
pub const PREVIEW_OSC_INPUTS: u8 = 8;
/// Inputs the numbered console actions reach (`Preview 1` through `Preview 9`).
pub const NUMBERED_INPUTS: u8 = 9;
/// Favourite transition buttons a console action may name.
pub const FAVORITE_KEYS: u8 = 4;
/// Overlay channels a console action may name.
pub const OVERLAY_KEYS: u8 = 4;
/// Recorded replay angles a console action may name (the eight-source maximum).
#[allow(clippy::cast_possible_truncation)] // the protocol caps replay sources at 8
pub const REPLAY_ANGLES: u8 = fm_protocol::MAX_REPLAY_RECORD_SOURCES as u8;
/// The replay speeds a console action may request, in percent.
pub const REPLAY_PLAY_SPEEDS: [u8; 4] = [25, 50, 75, 100];

/// Lowest monitor gain a MIDI value maps to, matching the mixer range.
pub const MONITOR_MIN_GAIN_MILLIDB: i32 = -96_000;
/// Highest monitor gain a MIDI value maps to, matching the mixer range.
pub const MONITOR_MAX_GAIN_MILLIDB: i32 = 24_000;

// ---------------------------------------------------------------------------
// Console actions
// ---------------------------------------------------------------------------

/// One console action a keyboard profile, MIDI control, or HID button drives.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ConsoleAction {
    /// The `n`th input (1 to [`NUMBERED_INPUTS`]) to Preview.
    Preview(u8),
    /// The `n`th input straight to Program on a cut: Preview, then Cut.
    Take(u8),
    /// The `n`th input straight to Program on the Fade: Preview, then Fade.
    QuickPlay(u8),
    /// Immediate Cut transition.
    Cut,
    /// Automatic Fade at the console's transition length.
    Fade,
    /// Toggle Fade to Black.
    FadeToBlack,
    /// Favourite transition button `n` (1 to [`FAVORITE_KEYS`]).
    Favorite(u8),
    /// Overlay channel `n` (1 to [`OVERLAY_KEYS`]): on with the Preview
    /// input, or off while on.
    Overlay(u8),
    /// GO on the Cues panel's list.
    CueGo,
    /// Step the slideshow on Program (else Preview) to its next slide.
    SlideNext,
    /// Step the slideshow on Program (else Preview) to its previous slide.
    SlidePrevious,
    /// Mark the replay in at the live frame.
    ReplayMarkIn,
    /// Mark the replay out at the live frame.
    ReplayMarkOut,
    /// Capture the marked range as a replay event.
    ReplayCapture,
    /// Play the console's Replay player, or pause it while it plays.
    ReplayPlayPause,
    /// Step the Replay player one frame back, paused.
    ReplayStepBack,
    /// Step the Replay player one frame on, paused.
    ReplayStepForward,
    /// Shuttle the Replay player backwards at 2x.
    ReplayShuttleBack,
    /// Shuttle the Replay player forwards at 2x.
    ReplayShuttleForward,
    /// Play the second Replay input's player, or pause it.
    ReplayPlayPauseB,
    /// Step the second Replay input's player one frame back, paused.
    ReplayStepBackB,
    /// Step the second Replay input's player one frame on, paused.
    ReplayStepForwardB,
    /// Shuttle the second Replay input's player backwards at 2x.
    ReplayShuttleBackB,
    /// Shuttle the second Replay input's player forwards at 2x.
    ReplayShuttleForwardB,
    /// Toggle the console's Replay player between live and recorded.
    ReplayLive,
    /// Toggle the second Replay input's player between live and recorded.
    ReplayLiveB,
    /// Show recorded angle `n` (1 to [`REPLAY_ANGLES`]) on the console's
    /// Replay player.
    ReplayAngle(u8),
    /// Show recorded angle `n` on the second Replay input's player.
    ReplayAngleB(u8),
    /// Play the console's Replay player at `n` percent.
    ReplayPlaySpeed(u8),
    /// Play the second Replay input's player at `n` percent.
    ReplayPlaySpeedB(u8),
}

impl ConsoleAction {
    /// Every action, in the order the profile editor lists them.
    #[must_use]
    pub fn all() -> Vec<Self> {
        let numbered = |make: fn(u8) -> Self| (1..=NUMBERED_INPUTS).map(make);
        numbered(Self::Preview)
            .chain(numbered(Self::Take))
            .chain(numbered(Self::QuickPlay))
            .chain([Self::Cut, Self::Fade, Self::FadeToBlack])
            .chain((1..=FAVORITE_KEYS).map(Self::Favorite))
            .chain((1..=OVERLAY_KEYS).map(Self::Overlay))
            .chain([
                Self::CueGo,
                Self::SlideNext,
                Self::SlidePrevious,
                Self::ReplayMarkIn,
                Self::ReplayMarkOut,
                Self::ReplayCapture,
                Self::ReplayPlayPause,
                Self::ReplayStepBack,
                Self::ReplayStepForward,
                Self::ReplayShuttleBack,
                Self::ReplayShuttleForward,
                Self::ReplayPlayPauseB,
                Self::ReplayStepBackB,
                Self::ReplayStepForwardB,
                Self::ReplayShuttleBackB,
                Self::ReplayShuttleForwardB,
                Self::ReplayLive,
                Self::ReplayLiveB,
            ])
            .chain((1..=REPLAY_ANGLES).map(Self::ReplayAngle))
            .chain((1..=REPLAY_ANGLES).map(Self::ReplayAngleB))
            .chain(REPLAY_PLAY_SPEEDS.into_iter().map(Self::ReplayPlaySpeed))
            .chain(REPLAY_PLAY_SPEEDS.into_iter().map(Self::ReplayPlaySpeedB))
            .collect()
    }

    /// Whether `self` names a bounded input, favourite, overlay, angle, or
    /// replay speed.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        match self {
            Self::Preview(n) | Self::Take(n) | Self::QuickPlay(n) => {
                matches!(n, 1..=NUMBERED_INPUTS)
            }
            Self::Favorite(n) => matches!(n, 1..=FAVORITE_KEYS),
            Self::Overlay(n) => matches!(n, 1..=OVERLAY_KEYS),
            Self::ReplayAngle(n) | Self::ReplayAngleB(n) => matches!(n, 1..=REPLAY_ANGLES),
            Self::ReplayPlaySpeed(percent) | Self::ReplayPlaySpeedB(percent) => {
                matches!(percent, 25 | 50 | 75 | 100)
            }
            Self::Cut
            | Self::Fade
            | Self::FadeToBlack
            | Self::CueGo
            | Self::SlideNext
            | Self::SlidePrevious
            | Self::ReplayMarkIn
            | Self::ReplayMarkOut
            | Self::ReplayCapture
            | Self::ReplayPlayPause
            | Self::ReplayStepBack
            | Self::ReplayStepForward
            | Self::ReplayShuttleBack
            | Self::ReplayShuttleForward
            | Self::ReplayPlayPauseB
            | Self::ReplayStepBackB
            | Self::ReplayStepForwardB
            | Self::ReplayShuttleBackB
            | Self::ReplayShuttleForwardB
            | Self::ReplayLive
            | Self::ReplayLiveB => true,
        }
    }

    /// The action's name in the preferences file.
    #[must_use]
    pub fn token(self) -> String {
        match self {
            Self::Preview(n) => format!("preview.{n}"),
            Self::Take(n) => format!("take.{n}"),
            Self::QuickPlay(n) => format!("quick_play.{n}"),
            Self::Cut => "cut".to_owned(),
            Self::Fade => "fade".to_owned(),
            Self::FadeToBlack => "fade_to_black".to_owned(),
            Self::Favorite(n) => format!("favorite.{n}"),
            Self::Overlay(n) => format!("overlay.{n}"),
            Self::CueGo => "cue_go".to_owned(),
            Self::SlideNext => "slide_next".to_owned(),
            Self::SlidePrevious => "slide_previous".to_owned(),
            Self::ReplayMarkIn => "replay_mark_in".to_owned(),
            Self::ReplayMarkOut => "replay_mark_out".to_owned(),
            Self::ReplayCapture => "replay_capture".to_owned(),
            Self::ReplayPlayPause => "replay_play_pause".to_owned(),
            Self::ReplayStepBack => "replay_step_back".to_owned(),
            Self::ReplayStepForward => "replay_step_forward".to_owned(),
            Self::ReplayShuttleBack => "replay_shuttle_back".to_owned(),
            Self::ReplayShuttleForward => "replay_shuttle_forward".to_owned(),
            Self::ReplayPlayPauseB => "replay_play_pause_b".to_owned(),
            Self::ReplayStepBackB => "replay_step_back_b".to_owned(),
            Self::ReplayStepForwardB => "replay_step_forward_b".to_owned(),
            Self::ReplayShuttleBackB => "replay_shuttle_back_b".to_owned(),
            Self::ReplayShuttleForwardB => "replay_shuttle_forward_b".to_owned(),
            Self::ReplayLive => "replay_live".to_owned(),
            Self::ReplayLiveB => "replay_live_b".to_owned(),
            Self::ReplayAngle(n) => format!("replay_angle.{n}"),
            Self::ReplayAngleB(n) => format!("replay_angle_b.{n}"),
            Self::ReplayPlaySpeed(n) => format!("replay_play_speed.{n}"),
            Self::ReplayPlaySpeedB(n) => format!("replay_play_speed_b.{n}"),
        }
    }

    /// Parses [`Self::token`].
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        Self::all()
            .into_iter()
            .find(|action| action.token() == token)
    }

    /// The action as the profile editor and the keyboard reference name it.
    #[must_use]
    pub fn label(self, l: Locale) -> String {
        let numbered = |msg, n: u8| l.format(msg, &[("n", Arg::Count(u64::from(n)))]);
        match self {
            Self::Preview(n) => numbered(Msg::ConsoleActionPreview, n),
            Self::Take(n) => numbered(Msg::ConsoleActionTake, n),
            Self::QuickPlay(n) => numbered(Msg::ConsoleActionQuickPlay, n),
            Self::Cut => l.text(Msg::ShortcutCut).to_owned(),
            Self::Fade => l.text(Msg::ShortcutFade).to_owned(),
            Self::FadeToBlack => l.text(Msg::ShortcutFadeToBlack).to_owned(),
            Self::Favorite(n) => numbered(Msg::ConsoleActionFavorite, n),
            Self::Overlay(n) => numbered(Msg::ConsoleActionOverlay, n),
            Self::CueGo => l.text(Msg::ShortcutCueGo).to_owned(),
            Self::SlideNext => l.text(Msg::CueActSlideNext).to_owned(),
            Self::SlidePrevious => l.text(Msg::CueActSlidePrevious).to_owned(),
            Self::ReplayMarkIn => l.text(Msg::ConsoleActionReplayMarkIn).to_owned(),
            Self::ReplayMarkOut => l.text(Msg::ConsoleActionReplayMarkOut).to_owned(),
            Self::ReplayCapture => l.text(Msg::ConsoleActionReplayCapture).to_owned(),
            Self::ReplayPlayPause => l.text(Msg::ConsoleActionReplayPlayPause).to_owned(),
            Self::ReplayStepBack => l.text(Msg::ConsoleActionReplayStepBack).to_owned(),
            Self::ReplayStepForward => l.text(Msg::ConsoleActionReplayStepForward).to_owned(),
            Self::ReplayShuttleBack => l.text(Msg::ConsoleActionReplayShuttleBack).to_owned(),
            Self::ReplayShuttleForward => l.text(Msg::ConsoleActionReplayShuttleForward).to_owned(),
            Self::ReplayPlayPauseB => l.text(Msg::ConsoleActionReplayPlayPauseB).to_owned(),
            Self::ReplayStepBackB => l.text(Msg::ConsoleActionReplayStepBackB).to_owned(),
            Self::ReplayStepForwardB => l.text(Msg::ConsoleActionReplayStepForwardB).to_owned(),
            Self::ReplayShuttleBackB => l.text(Msg::ConsoleActionReplayShuttleBackB).to_owned(),
            Self::ReplayShuttleForwardB => {
                l.text(Msg::ConsoleActionReplayShuttleForwardB).to_owned()
            }
            Self::ReplayLive => l.text(Msg::ConsoleActionReplayLive).to_owned(),
            Self::ReplayLiveB => l.text(Msg::ConsoleActionReplayLiveB).to_owned(),
            Self::ReplayAngle(n) => numbered(Msg::ConsoleActionReplayAngle, n),
            Self::ReplayAngleB(n) => numbered(Msg::ConsoleActionReplayAngleB, n),
            Self::ReplayPlaySpeed(n) => numbered(Msg::ConsoleActionReplayPlaySpeed, n),
            Self::ReplayPlaySpeedB(n) => numbered(Msg::ConsoleActionReplayPlaySpeedB, n),
        }
    }

    /// Whether this action requires the `select_preview` permission.
    #[must_use]
    pub const fn requires_preview(self) -> bool {
        matches!(self, Self::Preview(_) | Self::Take(_) | Self::QuickPlay(_))
    }

    /// Whether this action requires the `transition` permission.
    #[must_use]
    pub const fn requires_transition(self) -> bool {
        !matches!(self, Self::Preview(_))
    }

    /// Whether this action is an ordered operator command that must never be
    /// coalesced away with a neighbouring command.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        true
    }
}

/// A gate refusal for one console action, before resolving inputs or state.
///
/// The gate order is the shared [`ControlGate`] order: connection,
/// synchronized view, permission (Preview before Transition for Take and
/// `QuickPlay`), then manual or timed transition in flight.
#[must_use]
pub fn console_action_refusal(gate: ControlGate, action: ConsoleAction) -> Option<DeviceRefusal> {
    if action.requires_preview()
        && let Some(refusal) = gate.control_refusal(ControlPermission::SelectPreview)
    {
        return Some(DeviceRefusal::Session(refusal));
    }
    if action.requires_transition()
        && let Some(refusal) = gate.control_refusal(ControlPermission::Transition)
    {
        return Some(DeviceRefusal::Session(refusal));
    }
    None
}

/// The resolved effect of one console action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConsoleIntent {
    /// A Preview selection, Cut or Fade.
    Switching(SwitchingIntent),
    /// An automatic mix transition.
    Transition {
        kind: AutoTransitionKind,
        duration_frames: u32,
    },
    /// A Stinger transition.
    Stinger {
        slot: WireStingerSlotId,
        duration_frames: u32,
    },
    /// A Fade-to-Black toggle.
    FadeToBlack(FadeToBlackIntent),
    /// Toggle overlay channel `channel`.
    OverlayToggle { channel: u8 },
    /// GO on the Cues panel's list.
    CueGo,
    /// Step the active slideshow/document.
    Slide { navigation: PagedNavigation },
    /// A replay action that reads the current replay state.
    Replay { action: ConsoleAction },
}

/// The replicated data a console action resolves against.
#[derive(Clone, Copy, Debug)]
pub struct ConsoleActionContext<'a> {
    /// The show's inputs in bank order.
    pub inputs: &'a [InputId],
    /// The four favourite transition buttons.
    pub favorites: &'a [TransitionFavoriteStatus],
    /// The console's automatic transition length, in frames.
    pub transition_duration_frames: u32,
    /// The console's Fade-to-Black duration, in frames.
    pub fade_to_black_duration_frames: u32,
}

/// Resolves one console action against the shared gate and replicated state.
///
/// A `Preview` action produces the exact Preview selection, a `Cut` or `Fade`
/// produces that switching intent, and `Take`/`QuickPlay` produce the ordered
/// Preview-then-take pair. Favourite effects resolve to their transition
/// kind, Stinger slot, or Cut. Inputs and favourite slots are validated
/// before they are used.
///
/// # Errors
///
/// Returns the first session gate refusal, or the invalid-action, unknown
/// input-slot, or unknown favourite-slot refusal.
pub fn resolve_console_action(
    gate: ControlGate,
    action: ConsoleAction,
    context: ConsoleActionContext<'_>,
) -> Result<Vec<ConsoleIntent>, DeviceRefusal> {
    if let Some(refusal) = console_action_refusal(gate, action) {
        return Err(refusal);
    }
    if !action.is_valid() {
        return Err(DeviceRefusal::InvalidAction(action));
    }
    let input = |n: u8| -> Result<InputId, DeviceRefusal> {
        let index = usize::from(n.saturating_sub(1));
        context
            .inputs
            .get(index)
            .copied()
            .ok_or(DeviceRefusal::UnknownInputSlot(u32::from(n)))
    };
    let fade = SwitchingIntent::Fade {
        duration_frames: context.transition_duration_frames,
    };
    let intents = match action {
        ConsoleAction::Preview(n) => {
            vec![ConsoleIntent::Switching(SwitchingIntent::SelectPreview(
                input(n)?,
            ))]
        }
        ConsoleAction::Take(n) => vec![
            ConsoleIntent::Switching(SwitchingIntent::SelectPreview(input(n)?)),
            ConsoleIntent::Switching(SwitchingIntent::Cut),
        ],
        ConsoleAction::QuickPlay(n) => vec![
            ConsoleIntent::Switching(SwitchingIntent::SelectPreview(input(n)?)),
            ConsoleIntent::Switching(fade),
        ],
        ConsoleAction::Cut => vec![ConsoleIntent::Switching(SwitchingIntent::Cut)],
        ConsoleAction::Fade => vec![ConsoleIntent::Switching(fade)],
        ConsoleAction::FadeToBlack => vec![ConsoleIntent::FadeToBlack(FadeToBlackIntent::Toggle {
            duration_frames: context.fade_to_black_duration_frames,
        })],
        ConsoleAction::Favorite(n) => {
            let index = usize::from(n.saturating_sub(1));
            let favorite = *context
                .favorites
                .get(index)
                .ok_or(DeviceRefusal::UnknownFavoriteSlot(n))?;
            match favorite.effect {
                TransitionFavoriteEffect::Cut => {
                    vec![ConsoleIntent::Switching(SwitchingIntent::Cut)]
                }
                TransitionFavoriteEffect::Mix(kind) => vec![ConsoleIntent::Transition {
                    kind,
                    duration_frames: favorite.duration_frames,
                }],
                TransitionFavoriteEffect::Stinger(slot) => vec![ConsoleIntent::Stinger {
                    slot,
                    duration_frames: favorite.duration_frames,
                }],
            }
        }
        ConsoleAction::Overlay(channel) => vec![ConsoleIntent::OverlayToggle { channel }],
        ConsoleAction::CueGo => vec![ConsoleIntent::CueGo],
        ConsoleAction::SlideNext => vec![ConsoleIntent::Slide {
            navigation: PagedNavigation::Next,
        }],
        ConsoleAction::SlidePrevious => vec![ConsoleIntent::Slide {
            navigation: PagedNavigation::Previous,
        }],
        ConsoleAction::ReplayMarkIn
        | ConsoleAction::ReplayMarkOut
        | ConsoleAction::ReplayCapture
        | ConsoleAction::ReplayPlayPause
        | ConsoleAction::ReplayStepBack
        | ConsoleAction::ReplayStepForward
        | ConsoleAction::ReplayShuttleBack
        | ConsoleAction::ReplayShuttleForward
        | ConsoleAction::ReplayPlayPauseB
        | ConsoleAction::ReplayStepBackB
        | ConsoleAction::ReplayStepForwardB
        | ConsoleAction::ReplayShuttleBackB
        | ConsoleAction::ReplayShuttleForwardB
        | ConsoleAction::ReplayLive
        | ConsoleAction::ReplayLiveB
        | ConsoleAction::ReplayAngle(_)
        | ConsoleAction::ReplayAngleB(_)
        | ConsoleAction::ReplayPlaySpeed(_)
        | ConsoleAction::ReplayPlaySpeedB(_) => vec![ConsoleIntent::Replay { action }],
    };
    Ok(intents)
}

/// Console actions are ordered operator commands and never coalesce.
#[must_use]
pub fn coalesce_adjacent_console_action(
    _tail: &mut ConsoleAction,
    _incoming: &ConsoleAction,
) -> bool {
    false
}

/// Resolved console intents never coalesce with a neighbouring intent.
#[must_use]
pub fn coalesce_adjacent_console_intent(
    _tail: &mut ConsoleIntent,
    _incoming: &ConsoleIntent,
) -> bool {
    false
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

/// Why a device action, value, shortcut fire, or binding validation failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceRefusal {
    /// A shared client-side session gate or permission refusal.
    Session(Refusal),
    /// The project padlock prevents this edit.
    ProjectLocked,
    /// The action names a slot outside its bound or is otherwise invalid.
    InvalidAction(ConsoleAction),
    /// The console action, or OSC selection, names no such input position.
    UnknownInputSlot(u32),
    /// The console action names no such favourite button.
    UnknownFavoriteSlot(u8),
    /// The action has no manual form or no portable intent.
    Unsupported,
    /// No shortcut has the requested identifier.
    ShortcutMissing,
    /// The shortcut is disabled.
    ShortcutDisabled,
    /// Saving would not change the shortcut.
    ShortcutUnchanged,
    /// The shortcut name fails its bounds.
    ShortcutInvalidName,
    /// The shortcut key is one of the console's own keys.
    ShortcutKeyReserved,
    /// Another shortcut already uses this key in a conflicting scope.
    ShortcutKeyTaken,
    /// The shortcut's OSC name is outside its syntax.
    ShortcutOscInvalid,
    /// Another shortcut already answers this OSC name.
    ShortcutOscTaken,
    /// The shortcut has no actions.
    ShortcutNoActions,
    /// The shortcut has more than [`MAX_SHORTCUT_ACTIONS`] actions.
    ShortcutTooManyActions,
    /// The shortcut contains a wait or delay action.
    ShortcutWaits,
    /// The shortcut names no cue list.
    ShortcutNoList,
    /// The shortcut names no script.
    ShortcutNoScript,
    /// The whole shortcut fails the wire bounds.
    ShortcutInvalid,
    /// The project already holds [`MAX_SHORTCUTS`] shortcuts.
    ShortcutLimit,
    /// A fired action reads the firing control's value, but the fire carries
    /// none.
    ShortcutNeedsValue,
    /// An action a shortcut runs needs a session permission it lacks.
    ChainPermission(ControlPermission),
}

impl DeviceRefusal {
    /// The typed message key for this refusal.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::Session(refusal) => refusal.message(),
            Self::ProjectLocked => Msg::ReasonProjectLocked,
            Self::InvalidAction(_)
            | Self::UnknownFavoriteSlot(_)
            | Self::Unsupported
            | Self::ShortcutMissing => Msg::ReasonStateDisallows,
            Self::UnknownInputSlot(_) => Msg::ReasonUnknownInput,
            Self::ShortcutDisabled => Msg::UserShortcutReasonDisabled,
            Self::ShortcutUnchanged => Msg::UserShortcutReasonUnchanged,
            Self::ShortcutInvalidName => Msg::ScriptReasonName,
            Self::ShortcutKeyReserved => Msg::UserShortcutReasonReserved,
            Self::ShortcutKeyTaken => Msg::UserShortcutReasonKeyTaken,
            Self::ShortcutOscInvalid => Msg::UserShortcutReasonOsc,
            Self::ShortcutOscTaken => Msg::UserShortcutReasonOscTaken,
            Self::ShortcutNoActions => Msg::UserShortcutReasonNoActions,
            Self::ShortcutTooManyActions => Msg::UserShortcutReasonTooManyActions,
            Self::ShortcutWaits => Msg::UserShortcutReasonWaits,
            Self::ShortcutNoList => Msg::UserShortcutReasonNoList,
            Self::ShortcutNoScript => Msg::UserShortcutReasonNoScript,
            Self::ShortcutInvalid => Msg::UserShortcutReasonInvalid,
            Self::ShortcutLimit => Msg::UserShortcutReasonLimit,
            Self::ShortcutNeedsValue => Msg::UserShortcutReasonNeedsValue,
            Self::ChainPermission(permission) => match permission {
                ControlPermission::SelectPreview => Msg::CueReasonChainPreview,
                ControlPermission::ControlAudio => Msg::CueReasonChainAudio,
                ControlPermission::EditProject => Msg::CueReasonChainTitle,
                ControlPermission::Transition => Msg::ReasonNoTransition,
            },
        }
    }

    /// The refusal worded in `locale`.
    #[must_use]
    pub fn text(self, locale: Locale) -> &'static str {
        locale.text(self.message())
    }

    /// The English refusal text, for `&'static str` call sites.
    #[must_use]
    pub const fn english(self) -> &'static str {
        self.message().en()
    }
}

impl From<Refusal> for DeviceRefusal {
    fn from(refusal: Refusal) -> Self {
        Self::Session(refusal)
    }
}

// ---------------------------------------------------------------------------
// Keyboard strokes, fixed keys and key profiles
// ---------------------------------------------------------------------------

/// The toolkit-free key names a console stroke, profile or shortcut can use.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ConsoleKey {
    /// An ASCII letter `A` through `Z`, stored uppercase.
    Letter(char),
    /// A digit key `0` through `9`.
    Digit(u8),
    /// A function key `F1` through `F12`.
    Function(u8),
    /// Space.
    Space,
    /// Enter/Return.
    Enter,
    /// Tab.
    Tab,
    /// Escape.
    Escape,
    /// Comma.
    Comma,
    /// Period.
    Period,
    /// Equals (`=`).
    Equals,
    /// Plus (`+`).
    Plus,
    /// Minus (`-`).
    Minus,
    /// Question mark (`?`).
    Questionmark,
    /// Left arrow.
    ArrowLeft,
    /// Right arrow.
    ArrowRight,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Home.
    Home,
    /// End.
    End,
    /// Delete.
    Delete,
    /// Backspace.
    Backspace,
    /// Middle mouse button.
    MouseMiddle,
    /// Back mouse button.
    MouseBack,
    /// Forward mouse button.
    MouseForward,
}

impl ConsoleKey {
    /// Parses a key name using the console's canonical names and the common
    /// aliases a platform may report.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "Left" | "ArrowLeft" => Some(Self::ArrowLeft),
            "Right" | "ArrowRight" => Some(Self::ArrowRight),
            "Escape" | "Esc" => Some(Self::Escape),
            "Tab" => Some(Self::Tab),
            "Backspace" => Some(Self::Backspace),
            "Enter" | "Return" => Some(Self::Enter),
            "Delete" => Some(Self::Delete),
            "Home" => Some(Self::Home),
            "End" => Some(Self::End),
            "PageUp" => Some(Self::PageUp),
            "PageDown" => Some(Self::PageDown),
            " " | "Space" => Some(Self::Space),
            "," | "Comma" => Some(Self::Comma),
            "." | "Period" => Some(Self::Period),
            "=" | "Equal" | "Equals" | "NumpadEqual" => Some(Self::Equals),
            "+" | "Plus" => Some(Self::Plus),
            "-" | "−" | "Minus" => Some(Self::Minus),
            "?" | "Questionmark" => Some(Self::Questionmark),
            "MouseMiddle" => Some(Self::MouseMiddle),
            "MouseBack" => Some(Self::MouseBack),
            "MouseForward" => Some(Self::MouseForward),
            value if value.len() == 1 => {
                let byte = value.as_bytes()[0];
                if byte.is_ascii_digit() {
                    Some(Self::Digit(byte - b'0'))
                } else if byte.is_ascii_alphabetic() {
                    Some(Self::Letter(char::from(byte.to_ascii_uppercase())))
                } else {
                    None
                }
            }
            value => {
                let digits = value.strip_prefix('F')?;
                let number: u8 = digits.parse().ok()?;
                (1..=12)
                    .contains(&number)
                    .then_some(number)
                    .filter(|number| number.to_string() == digits)
                    .map(Self::Function)
            }
        }
    }

    /// The key's canonical name.
    #[must_use]
    pub fn name(self) -> String {
        match self {
            Self::Letter(letter) => letter.to_string(),
            Self::Digit(digit) => digit.to_string(),
            Self::Function(number) => format!("F{number}"),
            Self::Space => "Space".to_owned(),
            Self::Enter => "Enter".to_owned(),
            Self::Tab => "Tab".to_owned(),
            Self::Escape => "Escape".to_owned(),
            Self::Comma => "Comma".to_owned(),
            Self::Period => "Period".to_owned(),
            Self::Equals => "Equals".to_owned(),
            Self::Plus => "Plus".to_owned(),
            Self::Minus => "Minus".to_owned(),
            Self::Questionmark => "Questionmark".to_owned(),
            Self::ArrowLeft => "Left".to_owned(),
            Self::ArrowRight => "Right".to_owned(),
            Self::PageUp => "PageUp".to_owned(),
            Self::PageDown => "PageDown".to_owned(),
            Self::Home => "Home".to_owned(),
            Self::End => "End".to_owned(),
            Self::Delete => "Delete".to_owned(),
            Self::Backspace => "Backspace".to_owned(),
            Self::MouseMiddle => "MouseMiddle".to_owned(),
            Self::MouseBack => "MouseBack".to_owned(),
            Self::MouseForward => "MouseForward".to_owned(),
        }
    }

    /// Whether this name is a mouse button rather than a keyboard key.
    #[must_use]
    pub const fn is_mouse(self) -> bool {
        matches!(
            self,
            Self::MouseMiddle | Self::MouseBack | Self::MouseForward
        )
    }
}

/// One key press: a key with Ctrl (Cmd on macOS), Shift, and Alt held
/// exactly as given.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct KeyStroke {
    pub key: ConsoleKey,
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
}

impl KeyStroke {
    /// `key` alone.
    #[must_use]
    pub const fn plain(key: ConsoleKey) -> Self {
        Self {
            key,
            command: false,
            shift: false,
            alt: false,
        }
    }

    /// `key` with Ctrl (Cmd on macOS).
    #[must_use]
    pub const fn command(key: ConsoleKey) -> Self {
        Self {
            command: true,
            ..Self::plain(key)
        }
    }

    /// `key` with Shift.
    #[must_use]
    pub const fn shift(key: ConsoleKey) -> Self {
        Self {
            shift: true,
            ..Self::plain(key)
        }
    }

    /// `key` with Alt.
    #[must_use]
    pub const fn alt(key: ConsoleKey) -> Self {
        Self {
            alt: true,
            ..Self::plain(key)
        }
    }

    /// Whether a press matches this stroke exactly.
    #[must_use]
    pub fn matches_exact(self, pressed: Self) -> bool {
        self.key == pressed.key
            && self.command == pressed.command
            && self.shift == pressed.shift
            && self.alt == pressed.alt
    }

    /// egui's logical match: extra Shift and Alt modifiers are ignored.
    #[must_use]
    pub fn matches_logically(self, pattern: Self) -> bool {
        self.key == pattern.key
            && self.command == pattern.command
            && (!pattern.shift || self.shift)
            && (!pattern.alt || self.alt)
    }

    /// `Ctrl+Shift+Alt+F9`: the stroke as the console writes a key.
    #[must_use]
    pub fn text(self) -> String {
        key_stroke_text(&self.key.name(), self.command, self.shift, self.alt)
    }

    /// Parses [`Self::text`]: modifiers in that order, then a key name.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (name, command, shift, alt) = parse_key_stroke(text)?;
        let key = ConsoleKey::from_name(&name)?;
        (key_stroke_text(&key.name(), command, shift, alt) == text).then_some(Self {
            key,
            command,
            shift,
            alt,
        })
    }

    /// Whether the stroke presses the focused control while one has keyboard
    /// focus (Space and Enter alone).
    #[must_use]
    pub const fn presses_focus(self) -> bool {
        matches!(self.key, ConsoleKey::Space | ConsoleKey::Enter)
            && !self.command
            && !self.shift
            && !self.alt
    }

    /// The stroke a protocol shortcut key's first press names, when its key
    /// name is known.
    #[must_use]
    pub fn from_wire(key: &WireShortcutKey) -> Option<Self> {
        Some(Self {
            key: ConsoleKey::from_name(&key.key)?,
            command: key.command,
            shift: key.shift,
            alt: key.alt,
        })
    }
}

/// Writes a key name with its held modifiers as the console does:
/// `Ctrl`, `Shift`, `Alt` in that order, then `key_name`.
#[must_use]
pub fn key_stroke_text(key_name: &str, command: bool, shift: bool, alt: bool) -> String {
    let mut text = String::new();
    for (held, name) in [(command, "Ctrl"), (shift, "Shift"), (alt, "Alt")] {
        if held {
            text.push_str(name);
            text.push('+');
        }
    }
    text.push_str(key_name);
    text
}

/// Splits a written stroke into its key name and held modifiers, checking
/// modifier order and spelling without requiring a known key name.
#[must_use]
pub fn parse_key_stroke(text: &str) -> Option<(String, bool, bool, bool)> {
    let mut parts: Vec<&str> = text.split('+').collect();
    // `Ctrl++` names the Plus key.
    if text.ends_with("++") {
        parts.truncate(parts.len().saturating_sub(2));
        parts.push("+");
    }
    let (name, held) = parts.split_last()?;
    let mut command = false;
    let mut shift = false;
    let mut alt = false;
    let mut order = 0;
    for modifier in held {
        let (rank, flag) = match *modifier {
            "Ctrl" => (1, &mut command),
            "Shift" => (2, &mut shift),
            "Alt" => (3, &mut alt),
            _ => return None,
        };
        if rank <= order {
            return None;
        }
        order = rank;
        *flag = true;
    }
    Some(((*name).to_owned(), command, shift, alt))
}

/// A console key outside every profile, with the reference text that names
/// it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReservedKey {
    pub stroke: KeyStroke,
    /// Whether extra Shift and Alt modifiers still reach the key.
    pub logical: bool,
    /// The key text the keyboard reference shows for it.
    pub keys: &'static str,
}

#[allow(clippy::fn_params_excessive_bools)]
const fn reserved(
    key: ConsoleKey,
    command: bool,
    shift: bool,
    alt: bool,
    logical: bool,
    keys: &'static str,
) -> ReservedKey {
    ReservedKey {
        stroke: KeyStroke {
            key,
            command,
            shift,
            alt,
        },
        logical,
        keys,
    }
}

/// Every key the console reads in every context and while no panel owns the
/// keyboard, outside the active key profile, plus the focus keys.
pub const FIXED_CONSOLE_KEYS: &[ReservedKey] = &[
    reserved(ConsoleKey::Comma, true, false, false, false, "Ctrl+,"),
    reserved(
        ConsoleKey::Equals,
        true,
        false,
        false,
        false,
        "Ctrl+= · Ctrl+-",
    ),
    reserved(
        ConsoleKey::Plus,
        true,
        false,
        false,
        false,
        "Ctrl+= · Ctrl+-",
    ),
    reserved(
        ConsoleKey::Minus,
        true,
        false,
        false,
        false,
        "Ctrl+= · Ctrl+-",
    ),
    reserved(ConsoleKey::Digit(0), true, false, false, false, "Ctrl+0"),
    reserved(
        ConsoleKey::Questionmark,
        false,
        false,
        false,
        true,
        "? · F1",
    ),
    reserved(
        ConsoleKey::Function(1),
        false,
        false,
        false,
        false,
        "? · F1",
    ),
    reserved(ConsoleKey::Letter('G'), true, false, false, true, "Ctrl+G"),
    reserved(
        ConsoleKey::Letter('A'),
        true,
        true,
        false,
        true,
        "Ctrl+Shift+A",
    ),
    reserved(
        ConsoleKey::Letter('L'),
        true,
        true,
        false,
        true,
        "Ctrl+Shift+L",
    ),
    reserved(
        ConsoleKey::Letter('S'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+S",
    ),
    reserved(
        ConsoleKey::Letter('N'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+N",
    ),
    reserved(ConsoleKey::Letter('T'), false, false, false, false, "T"),
    reserved(
        ConsoleKey::PageUp,
        false,
        false,
        false,
        false,
        "PgUp / PgDn",
    ),
    reserved(
        ConsoleKey::PageDown,
        false,
        false,
        false,
        false,
        "PgUp / PgDn",
    ),
    reserved(ConsoleKey::End, false, false, false, false, "End"),
    reserved(ConsoleKey::Escape, false, false, false, false, "Esc"),
    reserved(ConsoleKey::Comma, false, false, false, false, ","),
    reserved(ConsoleKey::Period, false, false, false, false, "."),
    reserved(ConsoleKey::Letter('Z'), true, false, false, false, "Ctrl+Z"),
    reserved(
        ConsoleKey::Letter('Z'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+Z",
    ),
    reserved(
        ConsoleKey::Letter('R'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+R",
    ),
    reserved(
        ConsoleKey::Letter('O'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+O",
    ),
    reserved(
        ConsoleKey::Letter('K'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+K",
    ),
    reserved(
        ConsoleKey::Letter('M'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+M",
    ),
    reserved(
        ConsoleKey::Letter('D'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+D",
    ),
    reserved(
        ConsoleKey::Letter('X'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+X",
    ),
    reserved(
        ConsoleKey::Letter('E'),
        true,
        true,
        false,
        false,
        "Ctrl+Shift+E",
    ),
    reserved(ConsoleKey::Tab, false, false, false, true, "Tab"),
    reserved(ConsoleKey::Space, false, false, false, false, "Space"),
    reserved(ConsoleKey::Enter, false, false, false, false, "Enter"),
];

/// The fixed console key a press of `named` with `pressed` modifiers reaches,
/// by its reference text.
fn fixed_key(named: ConsoleKey, pressed: KeyStroke) -> Option<&'static ReservedKey> {
    FIXED_CONSOLE_KEYS.iter().find(|reserved| {
        reserved.stroke.key == named
            && if reserved.logical {
                pressed.matches_logically(reserved.stroke)
            } else {
                pressed.matches_exact(reserved.stroke)
            }
    })
}

/// The fixed console key (outside every key profile) a profile's `stroke`
/// would take, by its reference text. Space and Enter, which press the
/// focused control, are free for profiles: they reach a profile's action
/// only while no control has focus.
#[must_use]
pub fn fixed_console_key(stroke: KeyStroke) -> Option<&'static str> {
    if stroke.presses_focus() {
        return None;
    }
    fixed_key(stroke.key, stroke).map(|reserved| reserved.keys)
}

/// The console key a shortcut key would shadow, by its reference text: a
/// fixed console key, or a key of the active key profile `keymap`.
#[must_use]
pub fn reserved_by(key: &WireShortcutKey, keymap: &ConsoleKeymap) -> Option<String> {
    let named = ConsoleKey::from_name(&key.key)?;
    let pressed = KeyStroke {
        key: named,
        command: key.command,
        shift: key.shift,
        alt: key.alt,
    };
    if let Some(reserved) = fixed_key(named, pressed) {
        return Some(reserved.keys.to_owned());
    }
    keymap
        .action(pressed)
        .and_then(|action| keymap.stroke(action))
        .map(KeyStroke::text)
}

/// Why a key cannot be bound in a console key profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeymapRefusal {
    /// The console keeps the key outside every profile (its reference text).
    Fixed(&'static str),
    /// Another action of the profile has the key.
    Taken(ConsoleAction),
    /// The action is outside its wire bounds.
    InvalidAction(ConsoleAction),
    /// The same action appears more than once in one binding list.
    DuplicateAction(ConsoleAction),
    /// Console profiles bind keyboard keys, not mouse buttons.
    UnsupportedKey,
}

impl KeymapRefusal {
    /// The typed message key for this refusal.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::Fixed(_) => Msg::KeyProfilesFixed,
            Self::Taken(_) => Msg::KeyProfilesTaken,
            Self::InvalidAction(_) | Self::DuplicateAction(_) => Msg::ReasonStateDisallows,
            Self::UnsupportedKey => Msg::UserShortcutKeyUnsupported,
        }
    }

    /// The refusal worded in `locale`.
    #[must_use]
    pub fn text(self, locale: Locale) -> &'static str {
        locale.text(self.message())
    }

    /// The English refusal text.
    #[must_use]
    pub const fn english(self) -> &'static str {
        self.message().en()
    }
}

/// The keys one profile gives the console's actions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsoleKeymap {
    /// At most one key per action and one action per key, in
    /// [`ConsoleAction::all`] order.
    bindings: Vec<(ConsoleAction, KeyStroke)>,
}

impl Default for ConsoleKeymap {
    fn default() -> Self {
        Self::freemix()
    }
}

fn freemix_bindings() -> Vec<(ConsoleAction, KeyStroke)> {
    let mut bindings = Vec::new();
    for n in 1..=8 {
        bindings.push((
            ConsoleAction::Preview(n),
            KeyStroke::plain(ConsoleKey::Digit(n)),
        ));
    }
    bindings.extend([
        (
            ConsoleAction::Cut,
            KeyStroke::plain(ConsoleKey::Letter('C')),
        ),
        (
            ConsoleAction::Fade,
            KeyStroke::plain(ConsoleKey::Letter('F')),
        ),
        (
            ConsoleAction::FadeToBlack,
            KeyStroke::plain(ConsoleKey::Letter('B')),
        ),
    ]);
    for (n, key) in [(1, 5), (2, 6), (3, 7), (4, 8)] {
        bindings.push((
            ConsoleAction::Favorite(n),
            KeyStroke::plain(ConsoleKey::Function(key)),
        ));
    }
    bindings.push((
        ConsoleAction::CueGo,
        KeyStroke::plain(ConsoleKey::Letter('G')),
    ));
    bindings.extend([
        (
            ConsoleAction::SlideNext,
            KeyStroke::shift(ConsoleKey::ArrowRight),
        ),
        (
            ConsoleAction::SlidePrevious,
            KeyStroke::shift(ConsoleKey::ArrowLeft),
        ),
    ]);
    bindings.extend(replay_bindings());
    bindings
}

fn vmix_bindings() -> Vec<(ConsoleAction, KeyStroke)> {
    let mut bindings = Vec::new();
    for n in 1..=NUMBERED_INPUTS {
        let key = ConsoleKey::Digit(n);
        bindings.push((ConsoleAction::Preview(n), KeyStroke::plain(key)));
        bindings.push((ConsoleAction::Take(n), KeyStroke::command(key)));
        bindings.push((ConsoleAction::QuickPlay(n), KeyStroke::alt(key)));
    }
    bindings.extend([
        (ConsoleAction::Cut, KeyStroke::plain(ConsoleKey::Space)),
        (ConsoleAction::Fade, KeyStroke::plain(ConsoleKey::Enter)),
        (
            ConsoleAction::FadeToBlack,
            KeyStroke::command(ConsoleKey::Letter('B')),
        ),
    ]);
    for (n, key) in [(1, 1), (2, 2), (3, 3), (4, 4)] {
        bindings.push((
            ConsoleAction::Favorite(n),
            KeyStroke::command(ConsoleKey::Function(key)),
        ));
    }
    for (n, key) in [(1, 9), (2, 10), (3, 11), (4, 12)] {
        bindings.push((
            ConsoleAction::Overlay(n),
            KeyStroke::plain(ConsoleKey::Function(key)),
        ));
    }
    bindings.push((
        ConsoleAction::CueGo,
        KeyStroke::plain(ConsoleKey::Letter('G')),
    ));
    bindings.extend([
        (
            ConsoleAction::SlideNext,
            KeyStroke::shift(ConsoleKey::ArrowRight),
        ),
        (
            ConsoleAction::SlidePrevious,
            KeyStroke::shift(ConsoleKey::ArrowLeft),
        ),
    ]);
    bindings.extend(replay_bindings());
    bindings
}

fn replay_bindings() -> Vec<(ConsoleAction, KeyStroke)> {
    vec![
        (
            ConsoleAction::ReplayMarkIn,
            KeyStroke::plain(ConsoleKey::Letter('I')),
        ),
        (
            ConsoleAction::ReplayMarkOut,
            KeyStroke::plain(ConsoleKey::Letter('O')),
        ),
        (
            ConsoleAction::ReplayCapture,
            KeyStroke::plain(ConsoleKey::Letter('E')),
        ),
        (
            ConsoleAction::ReplayPlayPause,
            KeyStroke::plain(ConsoleKey::Letter('K')),
        ),
        (
            ConsoleAction::ReplayStepBack,
            KeyStroke::plain(ConsoleKey::ArrowLeft),
        ),
        (
            ConsoleAction::ReplayStepForward,
            KeyStroke::plain(ConsoleKey::ArrowRight),
        ),
        (
            ConsoleAction::ReplayShuttleBack,
            KeyStroke::plain(ConsoleKey::Letter('J')),
        ),
        (
            ConsoleAction::ReplayShuttleForward,
            KeyStroke::plain(ConsoleKey::Letter('L')),
        ),
    ]
}

impl ConsoleKeymap {
    /// The console's own `FreeMix` keys.
    #[must_use]
    pub fn freemix() -> Self {
        let mut keymap = Self {
            bindings: freemix_bindings(),
        };
        keymap.sort();
        keymap
    }

    /// The vMix-style profile's keys.
    #[must_use]
    pub fn vmix() -> Self {
        let mut keymap = Self {
            bindings: vmix_bindings(),
        };
        keymap.sort();
        keymap
    }

    /// Builds and validates a keymap from bindings.
    ///
    /// # Errors
    ///
    /// Returns [`KeymapRefusal`] for an invalid action, duplicate action,
    /// mouse key, fixed console key, or key another action already owns.
    pub fn from_bindings(bindings: Vec<(ConsoleAction, KeyStroke)>) -> Result<Self, KeymapRefusal> {
        let mut keymap = Self {
            bindings: Vec::with_capacity(bindings.len()),
        };
        for (action, stroke) in bindings {
            if !action.is_valid() {
                return Err(KeymapRefusal::InvalidAction(action));
            }
            if stroke.key.is_mouse() {
                return Err(KeymapRefusal::UnsupportedKey);
            }
            if keymap.stroke(action).is_some() {
                return Err(KeymapRefusal::DuplicateAction(action));
            }
            if let Some(keys) = fixed_console_key(stroke) {
                return Err(KeymapRefusal::Fixed(keys));
            }
            if let Some(owner) = keymap.owner(stroke) {
                return Err(KeymapRefusal::Taken(owner));
            }
            keymap.bindings.push((action, stroke));
        }
        keymap.sort();
        Ok(keymap)
    }

    /// Every action with a key, in [`ConsoleAction::all`] order.
    #[must_use]
    pub fn bindings(&self) -> &[(ConsoleAction, KeyStroke)] {
        &self.bindings
    }

    /// The action a press of `stroke` fires, if any.
    #[must_use]
    pub fn action(&self, stroke: KeyStroke) -> Option<ConsoleAction> {
        self.bindings
            .iter()
            .find(|(_, bound)| bound.matches_exact(stroke))
            .map(|(action, _)| *action)
    }

    /// The key of `action`, if the profile gives it one.
    #[must_use]
    pub fn stroke(&self, action: ConsoleAction) -> Option<KeyStroke> {
        self.bindings
            .iter()
            .find(|(bound, _)| *bound == action)
            .map(|(_, stroke)| *stroke)
    }

    /// The action already on `stroke`, if one is.
    #[must_use]
    pub fn owner(&self, stroke: KeyStroke) -> Option<ConsoleAction> {
        self.bindings
            .iter()
            .find(|(_, bound)| bound.matches_exact(stroke))
            .map(|(action, _)| *action)
    }

    /// Gives `action` the key `stroke` (or none).
    ///
    /// # Errors
    ///
    /// Returns [`KeymapRefusal`] for an invalid action, mouse key, fixed
    /// console key, or key another action owns.
    pub fn set_key(
        &mut self,
        action: ConsoleAction,
        stroke: Option<KeyStroke>,
    ) -> Result<(), KeymapRefusal> {
        if !action.is_valid() {
            return Err(KeymapRefusal::InvalidAction(action));
        }
        if let Some(stroke) = stroke {
            if stroke.key.is_mouse() {
                return Err(KeymapRefusal::UnsupportedKey);
            }
            if let Some(keys) = fixed_console_key(stroke) {
                return Err(KeymapRefusal::Fixed(keys));
            }
            if let Some(owner) = self.owner(stroke).filter(|owner| *owner != action) {
                return Err(KeymapRefusal::Taken(owner));
            }
        }
        self.set_unchecked(action, stroke);
        Ok(())
    }

    /// Replaces `action`'s binding without validation, for applying an
    /// already-validated profile's changes.
    pub(crate) fn set_unchecked(&mut self, action: ConsoleAction, stroke: Option<KeyStroke>) {
        self.bindings.retain(|(bound, _)| *bound != action);
        if let Some(stroke) = stroke {
            self.bindings.push((action, stroke));
        }
        self.sort();
    }

    fn sort(&mut self) {
        let order = ConsoleAction::all();
        self.bindings.sort_by_key(|(bound, _)| {
            order
                .iter()
                .position(|action| action == bound)
                .unwrap_or(usize::MAX)
        });
    }
}

// ---------------------------------------------------------------------------
// MIDI bindings and values
// ---------------------------------------------------------------------------

/// Which kind of MIDI message a trigger answers.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum MidiControlKind {
    /// A note (a pad or key).
    Note,
    /// A control change (a button, knob, or fader).
    Control,
    /// A non-registered parameter (a 14-bit controller number).
    Nrpn,
    /// A registered parameter (a 14-bit controller number).
    Rpn,
}

/// One note or controller of one MIDI channel.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct MidiTrigger {
    pub kind: MidiControlKind,
    /// The channel, `1..=16`.
    pub channel: u8,
    /// The note or controller number: `0..=127` for notes and controls,
    /// `0..=16383` for NRPN and RPN.
    pub number: u16,
}

impl MidiTrigger {
    /// A trigger, or `None` for a channel outside `1..=16` or a number
    /// outside the kind's range.
    #[must_use]
    pub const fn new(kind: MidiControlKind, channel: u8, number: u16) -> Option<Self> {
        let maximum = match kind {
            MidiControlKind::Note | MidiControlKind::Control => 127,
            MidiControlKind::Nrpn | MidiControlKind::Rpn => 16_383,
        };
        if channel == 0 || channel > 16 || number > maximum {
            return None;
        }
        Some(Self {
            kind,
            channel,
            number,
        })
    }

    /// Whether the public fields hold a bounded channel and number.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        let maximum = match self.kind {
            MidiControlKind::Note | MidiControlKind::Control => 127,
            MidiControlKind::Nrpn | MidiControlKind::Rpn => 16_383,
        };
        self.channel >= 1 && self.channel <= 16 && self.number <= maximum
    }

    /// The trigger's name in the preferences file: `note.1.60`, `cc.10.7`.
    #[must_use]
    pub fn token(self) -> String {
        let kind = match self.kind {
            MidiControlKind::Note => "note",
            MidiControlKind::Control => "cc",
            MidiControlKind::Nrpn => "nrpn",
            MidiControlKind::Rpn => "rpn",
        };
        format!("{kind}.{}.{}", self.channel, self.number)
    }

    /// Parses [`Self::token`].
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        let mut parts = token.split('.');
        let kind = match parts.next()? {
            "note" => MidiControlKind::Note,
            "cc" => MidiControlKind::Control,
            "nrpn" => MidiControlKind::Nrpn,
            "rpn" => MidiControlKind::Rpn,
            _ => return None,
        };
        let number = |text: &str| {
            let value: u16 = text.parse().ok()?;
            (value.to_string() == text).then_some(value)
        };
        let channel = u8::try_from(number(parts.next()?)?).ok()?;
        let value = number(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Self::new(kind, channel, value)
    }

    /// The trigger as the console shows it: `Note 60 · ch 1`.
    #[must_use]
    pub fn text(self, l: Locale) -> String {
        let msg = match self.kind {
            MidiControlKind::Note => Msg::MidiNote,
            MidiControlKind::Control => Msg::MidiControl,
            MidiControlKind::Nrpn => Msg::MidiNrpn,
            MidiControlKind::Rpn => Msg::MidiRpn,
        };
        l.format(
            msg,
            &[
                ("number", Arg::Count(u64::from(self.number))),
                ("channel", Arg::Count(u64::from(self.channel))),
            ],
        )
    }
}

/// One note or controller message a controller sent: the note's velocity
/// (0 is a note off) or the controller's value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MidiInput {
    pub trigger: MidiTrigger,
    pub value: u8,
}

/// One bound control's lamp: `value` 127 lights it, 0 darkens it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MidiFeedback {
    pub trigger: MidiTrigger,
    pub value: u8,
}

/// A continuous console value a MIDI fader or knob can drive.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum MidiValueTarget {
    /// The monitor bus's headphone level; 0 is the fader's floor and 127
    /// its ceiling.
    MonitorLevel,
}

impl MidiValueTarget {
    /// Every value target, in the order the profile editor lists them.
    #[must_use]
    pub const fn all() -> [Self; 1] {
        [Self::MonitorLevel]
    }

    /// The target's name in the preferences file.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::MonitorLevel => "monitor_level",
        }
    }

    /// Parses [`Self::token`].
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        Self::all()
            .into_iter()
            .find(|target| target.token() == token)
    }

    /// The session permission this value target requires.
    #[must_use]
    pub const fn permission(self) -> ControlPermission {
        match self {
            Self::MonitorLevel => ControlPermission::ControlAudio,
        }
    }

    /// The intent `input` resolves to for this target.
    #[must_use]
    pub fn value_intent(self, input: MidiInput, monitor_muted: bool) -> ValueIntent {
        match self {
            Self::MonitorLevel => ValueIntent::MonitorLevel {
                gain_millidb: midi_to_monitor_gain_millidb(input.value),
                muted: monitor_muted,
            },
        }
    }

    /// The 0-127 feedback value for the target's replicated state.
    #[must_use]
    pub fn feedback_value(self, monitor_gain_millidb: i32) -> u8 {
        match self {
            Self::MonitorLevel => monitor_gain_to_midi_value(monitor_gain_millidb),
        }
    }
}

/// Maps a MIDI controller value (clamped to `0..=127`) onto the monitor gain
/// range [`MONITOR_MIN_GAIN_MILLIDB`]..=[`MONITOR_MAX_GAIN_MILLIDB`].
#[must_use]
pub fn midi_to_monitor_gain_millidb(value: u8) -> i32 {
    let value = i32::from(value.min(127));
    MONITOR_MIN_GAIN_MILLIDB + value * (MONITOR_MAX_GAIN_MILLIDB - MONITOR_MIN_GAIN_MILLIDB) / 127
}

/// Maps a monitor gain onto the 0-127 value a motor fader shows, clamping
/// gains outside the mixer range to the ends.
#[must_use]
pub fn monitor_gain_to_midi_value(gain_millidb: i32) -> u8 {
    let clamped = gain_millidb.clamp(MONITOR_MIN_GAIN_MILLIDB, MONITOR_MAX_GAIN_MILLIDB);
    let mapped = (clamped - MONITOR_MIN_GAIN_MILLIDB) * 127
        / (MONITOR_MAX_GAIN_MILLIDB - MONITOR_MIN_GAIN_MILLIDB);
    u8::try_from(mapped).unwrap_or(127)
}

/// A continuous control's resolved value intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValueIntent {
    /// Set the monitor bus level and keep its mute state.
    MonitorLevel { gain_millidb: i32, muted: bool },
}

impl ValueIntent {
    /// The value target this intent drives.
    #[must_use]
    pub const fn target(self) -> MidiValueTarget {
        match self {
            Self::MonitorLevel { .. } => MidiValueTarget::MonitorLevel,
        }
    }

    /// The exact protocol mixer operation for this accepted value intent.
    #[must_use]
    pub fn audio_mixer_operation(self) -> AudioMixerOperation {
        match self {
            Self::MonitorLevel {
                gain_millidb,
                muted,
            } => AudioMixerOperation::SetMonitorLevel {
                gain_millidb,
                muted,
            },
        }
    }
}

impl From<ValueIntent> for AudioMixerOperation {
    fn from(intent: ValueIntent) -> Self {
        intent.audio_mixer_operation()
    }
}

/// Resolves one MIDI value message against the shared gate and target.
///
/// # Errors
///
/// Returns the session gate or permission refusal that blocks the target.
pub fn resolve_midi_value(
    gate: ControlGate,
    target: MidiValueTarget,
    input: MidiInput,
    monitor_muted: bool,
) -> Result<ValueIntent, DeviceRefusal> {
    if let Some(refusal) = gate.control_refusal(target.permission()) {
        return Err(DeviceRefusal::Session(refusal));
    }
    Ok(target.value_intent(input, monitor_muted))
}

/// Adjacent value intents for the same target are replaceable latest-wins
/// values, mirroring the mixer queue's monitor-level coalescing.
#[must_use]
pub fn coalesce_adjacent_value_intent(tail: &mut ValueIntent, incoming: &ValueIntent) -> bool {
    match (tail, incoming) {
        (
            ValueIntent::MonitorLevel {
                gain_millidb: current_gain,
                muted: current_muted,
            },
            ValueIntent::MonitorLevel {
                gain_millidb,
                muted,
            },
        ) => {
            *current_gain = *gain_millidb;
            *current_muted = *muted;
            true
        }
    }
}

/// The console's MIDI bindings.
#[derive(Clone, Debug, Default)]
#[allow(clippy::zero_sized_map_values)] // value targets stay unit enums
pub struct MidiBindings {
    bindings: BTreeMap<MidiTrigger, ConsoleAction>,
    /// Continuous controls bound to a value rather than an action.
    values: BTreeMap<MidiTrigger, MidiValueTarget>,
    /// Triggers held since their press (runtime only).
    held: BTreeSet<MidiTrigger>,
}

impl PartialEq for MidiBindings {
    fn eq(&self, other: &Self) -> bool {
        self.bindings == other.bindings && self.values == other.values
    }
}

impl Eq for MidiBindings {}

/// The replay transport a controller's transport buttons drive, in note
/// order from channel 1 note 36.
pub const REPLAY_TRANSPORT: [(u16, ConsoleAction); 8] = [
    (36, ConsoleAction::ReplayMarkIn),
    (37, ConsoleAction::ReplayMarkOut),
    (38, ConsoleAction::ReplayCapture),
    (39, ConsoleAction::ReplayPlayPause),
    (40, ConsoleAction::ReplayStepBack),
    (41, ConsoleAction::ReplayStepForward),
    (42, ConsoleAction::ReplayShuttleBack),
    (43, ConsoleAction::ReplayShuttleForward),
];

/// The second controller's transport, in note order from channel 2 note 39.
pub const REPLAY_TRANSPORT_B: [(u16, ConsoleAction); 5] = [
    (39, ConsoleAction::ReplayPlayPauseB),
    (40, ConsoleAction::ReplayStepBackB),
    (41, ConsoleAction::ReplayStepForwardB),
    (42, ConsoleAction::ReplayShuttleBackB),
    (43, ConsoleAction::ReplayShuttleForwardB),
];

const MIDI_PREFIX: &str = "keymap.midi.";
const MIDI_VALUE_PREFIX: &str = "keymap.midi.value.";

impl MidiBindings {
    /// Every action binding, by trigger.
    pub fn bindings(&self) -> impl Iterator<Item = (MidiTrigger, ConsoleAction)> + '_ {
        self.bindings
            .iter()
            .map(|(trigger, action)| (*trigger, *action))
    }

    /// The trigger bound to action `action`, if any.
    #[must_use]
    pub fn trigger_of(&self, action: ConsoleAction) -> Option<MidiTrigger> {
        self.bindings
            .iter()
            .find_map(|(trigger, bound)| (*bound == action).then_some(*trigger))
    }

    /// The action `trigger` drives, if any.
    #[must_use]
    pub fn action(&self, trigger: MidiTrigger) -> Option<ConsoleAction> {
        self.bindings.get(&trigger).copied()
    }

    /// Binds `trigger` to `action`, taking it from any other action or value
    /// and dropping `action`'s previous trigger; `false` (and nothing
    /// changes) for an invalid action/trigger or when the console already
    /// keeps [`MAX_MIDI_BINDINGS`] other bindings.
    pub fn bind(&mut self, trigger: MidiTrigger, action: ConsoleAction) -> bool {
        if !trigger.is_valid() || !action.is_valid() {
            return false;
        }
        let previous = self.trigger_of(action);
        let grows = previous.is_none() && !self.bindings.contains_key(&trigger);
        if grows && self.bindings.len() + self.values.len() >= MAX_MIDI_BINDINGS {
            return false;
        }
        if let Some(previous) = previous {
            self.bindings.remove(&previous);
        }
        self.values.remove(&trigger);
        self.bindings.insert(trigger, action);
        true
    }

    /// Binds channel 1 notes 36 through 43 to the replay transport, taking
    /// each from any other action or control.
    pub fn bind_replay_transport(&mut self) -> usize {
        REPLAY_TRANSPORT
            .into_iter()
            .filter(|(note, action)| {
                MidiTrigger::new(MidiControlKind::Note, 1, *note)
                    .is_some_and(|trigger| self.bind(trigger, *action))
            })
            .count()
    }

    /// Binds channel 2 notes 39 through 43 to the second Replay input's
    /// transport, taking each from any other action or control.
    pub fn bind_replay_transport_b(&mut self) -> usize {
        REPLAY_TRANSPORT_B
            .into_iter()
            .filter(|(note, action)| {
                MidiTrigger::new(MidiControlKind::Note, 2, *note)
                    .is_some_and(|trigger| self.bind(trigger, *action))
            })
            .count()
    }

    /// The trigger bound to value `target`, if any.
    #[must_use]
    pub fn value_trigger(&self, target: MidiValueTarget) -> Option<MidiTrigger> {
        self.values
            .iter()
            .find_map(|(trigger, bound)| (*bound == target).then_some(*trigger))
    }

    /// The value `trigger` drives, if any.
    #[must_use]
    pub fn value_target(&self, trigger: MidiTrigger) -> Option<MidiValueTarget> {
        self.values.get(&trigger).copied()
    }

    /// Every value binding, by trigger.
    pub fn value_bindings(&self) -> impl Iterator<Item = (MidiTrigger, MidiValueTarget)> + '_ {
        self.values
            .iter()
            .map(|(trigger, target)| (*trigger, *target))
    }

    /// Binds `trigger` to value `target`, taking it from any action or other
    /// value and dropping `target`'s previous trigger; `false` (and nothing
    /// changes) for an invalid trigger or at [`MAX_MIDI_BINDINGS`].
    pub fn bind_value(&mut self, trigger: MidiTrigger, target: MidiValueTarget) -> bool {
        if !trigger.is_valid() {
            return false;
        }
        let previous = self.value_trigger(target);
        let grows = previous.is_none() && !self.values.contains_key(&trigger);
        if grows && self.bindings.len() + self.values.len() >= MAX_MIDI_BINDINGS {
            return false;
        }
        if let Some(previous) = previous {
            self.values.remove(&previous);
        }
        self.bindings.remove(&trigger);
        self.values.insert(trigger, target);
        true
    }

    /// Drops `target`'s value binding; whether it had one.
    pub fn unbind_value(&mut self, target: MidiValueTarget) -> bool {
        match self.value_trigger(target) {
            Some(trigger) => self.values.remove(&trigger).is_some(),
            None => false,
        }
    }

    /// Drops `action`'s binding; whether it had one.
    pub fn unbind(&mut self, action: ConsoleAction) -> bool {
        match self.trigger_of(action) {
            Some(trigger) => self.bindings.remove(&trigger).is_some(),
            None => false,
        }
    }

    /// The presses among `inputs`, in order: a note on with a nonzero
    /// velocity or a controller reaching 64 from below, each until its
    /// release (a note off, a zero velocity, or a controller below 64).
    pub fn presses(&mut self, inputs: &[MidiInput]) -> Vec<MidiTrigger> {
        let mut presses = Vec::new();
        for input in inputs {
            let down = match input.trigger.kind {
                MidiControlKind::Note => input.value > 0,
                MidiControlKind::Control | MidiControlKind::Nrpn | MidiControlKind::Rpn => {
                    input.value >= 64
                }
            };
            if !down {
                self.held.remove(&input.trigger);
            } else if self.held.insert(input.trigger) {
                presses.push(input.trigger);
            }
        }
        presses
    }

    /// The bindings as preference lines, by trigger.
    #[must_use]
    pub fn preference_entries(&self) -> Vec<(String, String)> {
        self.bindings
            .iter()
            .map(|(trigger, action)| (format!("{MIDI_PREFIX}{}", trigger.token()), action.token()))
            .chain(self.values.iter().map(|(trigger, target)| {
                (
                    format!("{MIDI_VALUE_PREFIX}{}", trigger.token()),
                    target.token().to_owned(),
                )
            }))
            .collect()
    }

    /// Applies one preference line; `false` for a key that is not a MIDI
    /// binding or an unusable one.
    pub fn apply_preference(&mut self, key: &str, value: &str) -> bool {
        if let Some(rest) = key.strip_prefix(MIDI_VALUE_PREFIX) {
            let Some(trigger) = MidiTrigger::from_token(rest) else {
                return false;
            };
            let Some(target) = MidiValueTarget::from_token(value) else {
                return false;
            };
            return self.bind_value(trigger, target);
        }
        let Some(trigger) = key
            .strip_prefix(MIDI_PREFIX)
            .and_then(MidiTrigger::from_token)
        else {
            return false;
        };
        let Some(action) = ConsoleAction::from_token(value) else {
            return false;
        };
        self.bind(trigger, action)
    }

    /// Whether `key` names a MIDI binding line.
    #[must_use]
    pub fn is_preference_key(key: &str) -> bool {
        key.starts_with(MIDI_PREFIX)
    }
}

// ---------------------------------------------------------------------------
// HID bindings
// ---------------------------------------------------------------------------

/// One device's button: its name and Linux input key code.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct HidTrigger {
    pub device: String,
    pub code: u16,
}

impl HidTrigger {
    /// A trigger, or `None` for a blank or overlong device name.
    #[must_use]
    pub fn new(device: impl Into<String>, code: u16) -> Option<Self> {
        let device = device.into();
        if device.trim().is_empty() || device.len() > MAX_HID_DEVICE_BYTES {
            None
        } else {
            Some(Self { device, code })
        }
    }

    /// Whether the public fields hold a usable device name.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.device.trim().is_empty() && self.device.len() <= MAX_HID_DEVICE_BYTES
    }

    /// The trigger in the preferences file: `<len>:<device>.<code>`.
    #[must_use]
    pub fn token(&self) -> String {
        format!("{}:{}.{}", self.device.len(), self.device, self.code)
    }

    /// Parses [`Self::token`].
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        let (length, rest) = token.split_once(':')?;
        let length: usize = length.parse().ok()?;
        if length == 0 || length > MAX_HID_DEVICE_BYTES || rest.len() < length + 1 {
            return None;
        }
        let (device, rest) = rest.split_at(length);
        let code = rest.strip_prefix('.')?.parse().ok()?;
        Self::new(device, code)
    }

    /// The trigger as the console shows it: `X-keys-18 · 59`.
    #[must_use]
    pub fn text(&self, l: Locale) -> String {
        l.format(
            Msg::HidTriggerText,
            &[
                ("device", Arg::Str(&self.device)),
                ("code", Arg::Count(u64::from(self.code))),
            ],
        )
    }
}

/// One HID press or release the reader reports.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HidInput {
    pub trigger: HidTrigger,
    pub pressed: bool,
}

/// The console's HID bindings.
#[derive(Clone, Debug, Default)]
pub struct HidBindings {
    bindings: BTreeMap<HidTrigger, ConsoleAction>,
    /// Triggers held since their press (runtime only).
    held: BTreeSet<HidTrigger>,
}

impl PartialEq for HidBindings {
    fn eq(&self, other: &Self) -> bool {
        self.bindings == other.bindings
    }
}

impl Eq for HidBindings {}

const HID_PREFIX: &str = "keymap.hid.";

impl HidBindings {
    /// Every binding, by trigger.
    pub fn bindings(&self) -> impl Iterator<Item = (&HidTrigger, ConsoleAction)> + '_ {
        self.bindings
            .iter()
            .map(|(trigger, action)| (trigger, *action))
    }

    /// The trigger bound to `action`, if any.
    #[must_use]
    pub fn trigger_of(&self, action: ConsoleAction) -> Option<&HidTrigger> {
        self.bindings
            .iter()
            .find_map(|(trigger, bound)| (*bound == action).then_some(trigger))
    }

    /// The action `trigger` drives, if any.
    #[must_use]
    pub fn action(&self, trigger: &HidTrigger) -> Option<ConsoleAction> {
        self.bindings.get(trigger).copied()
    }

    /// Binds `trigger` to `action`, dropping `action`'s previous trigger;
    /// `false` (and nothing changes) for an invalid action/trigger or at
    /// [`MAX_HID_BINDINGS`].
    pub fn bind(&mut self, trigger: HidTrigger, action: ConsoleAction) -> bool {
        if !trigger.is_valid() || !action.is_valid() {
            return false;
        }
        let previous = self.trigger_of(action).cloned();
        let grows = previous.is_none() && !self.bindings.contains_key(&trigger);
        if grows && self.bindings.len() >= MAX_HID_BINDINGS {
            return false;
        }
        if let Some(previous) = previous {
            self.bindings.remove(&previous);
        }
        self.bindings.insert(trigger, action);
        true
    }

    /// Unbinds `action`; `false` when it had no binding.
    pub fn unbind(&mut self, action: ConsoleAction) -> bool {
        let Some(trigger) = self.trigger_of(action).cloned() else {
            return false;
        };
        self.bindings.remove(&trigger);
        true
    }

    /// The triggers pressed since the last call, in order.
    pub fn presses(&mut self, inputs: &[HidInput]) -> Vec<HidTrigger> {
        let mut presses = Vec::new();
        for input in inputs {
            if !input.pressed {
                self.held.remove(&input.trigger);
            } else if self.held.insert(input.trigger.clone()) {
                presses.push(input.trigger.clone());
            }
        }
        presses
    }

    /// The bindings as preference lines, by trigger.
    #[must_use]
    pub fn preference_entries(&self) -> Vec<(String, String)> {
        self.bindings
            .iter()
            .map(|(trigger, action)| (format!("{HID_PREFIX}{}", trigger.token()), action.token()))
            .collect()
    }

    /// Applies one preference line; `false` for a key that is not an HID
    /// binding or an unusable one.
    pub fn apply_preference(&mut self, key: &str, value: &str) -> bool {
        let Some(trigger) = key
            .strip_prefix(HID_PREFIX)
            .and_then(HidTrigger::from_token)
        else {
            return false;
        };
        let Some(action) = ConsoleAction::from_token(value) else {
            return false;
        };
        self.bind(trigger, action)
    }

    /// Whether `key` names an HID binding line.
    #[must_use]
    pub fn is_preference_key(key: &str) -> bool {
        key.starts_with(HID_PREFIX)
    }
}

// ---------------------------------------------------------------------------
// Shortcut binding validation and fire resolution
// ---------------------------------------------------------------------------

/// The replicated project data a shortcut fire resolves against.
#[derive(Clone, Copy, Debug)]
pub struct ShortcutFireContext<'a> {
    pub shortcuts: &'a [ShortcutStatus],
    pub cue_lists: &'a [CueListStatus],
    pub scripts: &'a [ScriptStatus],
}

/// An accepted shortcut fire, carrying its selected input target and optional
/// firing-control value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShortcutFireIntent {
    pub shortcut: u64,
    pub targets: WireTargetBindings,
    pub value: Option<FireValue>,
}

/// The shortcut whose OSC name is `name`, if any.
#[must_use]
pub fn by_osc<'a>(shortcuts: &'a [ShortcutStatus], name: &str) -> Option<&'a ShortcutStatus> {
    shortcuts
        .iter()
        .find(|shortcut| shortcut.spec.osc.as_deref() == Some(name))
}

/// Whether `action` takes its gain from the firing control's value.
fn reads_fire_value(action: &WireCueAction) -> bool {
    matches!(
        action,
        WireCueAction::AudioGain {
            gain: CueGain::Fired { .. },
            ..
        }
    )
}

/// Whether the shortcut's cue actions read the firing control's value.
#[must_use]
pub fn shortcut_reads_fire_value(shortcut: &ShortcutStatus) -> bool {
    matches!(
        &shortcut.spec.action,
        WireShortcutAction::Actions(actions) if actions.iter().any(reads_fire_value)
    )
}

/// Why a fire of `shortcut` carrying `value` cannot run, if it cannot: an
/// action taking its gain from the firing control needs a value, which only
/// an OSC message, fader, or typed control sends.
#[must_use]
pub fn value_block(shortcut: &ShortcutStatus, value: Option<FireValue>) -> Option<DeviceRefusal> {
    (value.is_none() && shortcut_reads_fire_value(shortcut))
        .then_some(DeviceRefusal::ShortcutNeedsValue)
}

/// The permission of the direct command equivalent to a cue action.
const fn action_capability(action: &WireCueAction) -> Option<ControlPermission> {
    match action {
        WireCueAction::Preview { .. } => Some(ControlPermission::SelectPreview),
        WireCueAction::AudioGain { .. } | WireCueAction::AudioMute { .. } => {
            Some(ControlPermission::ControlAudio)
        }
        WireCueAction::TitleText { .. } | WireCueAction::TitleNumber { .. } => {
            Some(ControlPermission::EditProject)
        }
        _ => None,
    }
}

/// The permission of a script verb beyond `transition`.
const fn verb_capability(verb: ScriptVerb) -> Option<ControlPermission> {
    match verb {
        ScriptVerb::Preview => Some(ControlPermission::SelectPreview),
        ScriptVerb::Gain | ScriptVerb::Mute | ScriptVerb::Unmute => {
            Some(ControlPermission::ControlAudio)
        }
        ScriptVerb::TitleText | ScriptVerb::TitleNumber | ScriptVerb::TitleAdd => {
            Some(ControlPermission::EditProject)
        }
        _ => None,
    }
}

/// Why this session may not fire cue `cue` of `list`: each action needs the
/// permission its direct command needs, a script step needs every verb's
/// permission, and auto-followed cues join the chain. Preview, audio, then
/// edit permissions are reported in that order.
fn chain_permission_refusal(
    gate: ControlGate,
    scripts: &[ScriptStatus],
    list: &CueListStatus,
    cue: u64,
) -> Option<DeviceRefusal> {
    let start = list.spec.cues.iter().position(|found| found.id == cue)?;
    let (mut preview, mut audio, mut edit) = (false, false, false);
    for found in &list.spec.cues[start..] {
        for action in &found.actions {
            let needs: Vec<Option<ControlPermission>> = match action {
                WireCueAction::RunScript { script } => scripts
                    .iter()
                    .find(|candidate| candidate.id == *script)
                    .map(|found| script_verbs(&found.spec.source))
                    .unwrap_or_default()
                    .into_iter()
                    .map(verb_capability)
                    .collect(),
                action => vec![action_capability(action)],
            };
            for need in needs {
                match need {
                    Some(ControlPermission::SelectPreview) => preview = true,
                    Some(ControlPermission::ControlAudio) => audio = true,
                    Some(ControlPermission::EditProject) => edit = true,
                    Some(ControlPermission::Transition) | None => {}
                }
            }
        }
        if !found.auto_follow {
            break;
        }
    }
    let permissions = gate.permissions;
    if preview && !permissions.select_preview {
        Some(DeviceRefusal::ChainPermission(
            ControlPermission::SelectPreview,
        ))
    } else if audio && !permissions.control_audio {
        Some(DeviceRefusal::ChainPermission(
            ControlPermission::ControlAudio,
        ))
    } else if edit && !permissions.edit_project {
        Some(DeviceRefusal::ChainPermission(
            ControlPermission::EditProject,
        ))
    } else {
        None
    }
}

/// Why this session may not fire `shortcut`, if it may not: an unknown
/// shortcut, the shared transition gate, a disabled shortcut, a cue list or
/// script the project no longer has, then a permission one of its actions
/// needs, and finally a missing firing-control value.
///
/// # Errors
///
/// Returns the first missing-shortcut, session, disabled, missing-target,
/// chain-permission, or value refusal that blocks the fire.
#[allow(clippy::too_many_lines)] // one arm per shortcut action family
pub fn resolve_shortcut_fire(
    gate: ControlGate,
    context: ShortcutFireContext<'_>,
    shortcut: u64,
    selected_input: Option<InputId>,
    value: Option<FireValue>,
) -> Result<ShortcutFireIntent, DeviceRefusal> {
    let found = context
        .shortcuts
        .iter()
        .find(|candidate| candidate.id == shortcut)
        .ok_or(DeviceRefusal::ShortcutMissing)?;
    if let Some(refusal) = gate.control_refusal(ControlPermission::Transition) {
        return Err(DeviceRefusal::Session(refusal));
    }
    if !found.spec.enabled {
        return Err(DeviceRefusal::ShortcutDisabled);
    }
    match &found.spec.action {
        WireShortcutAction::Actions(actions) => {
            let list = CueListStatus {
                id: 0,
                spec: fm_protocol::CueListSpec {
                    name: String::new(),
                    cues: vec![fm_protocol::WireCue {
                        id: 1,
                        name: String::new(),
                        auto_follow: false,
                        actions: actions.clone(),
                    }],
                },
                state: fm_protocol::CueRunStatus::default(),
            };
            if let Some(refusal) = chain_permission_refusal(gate, context.scripts, &list, 1) {
                return Err(refusal);
            }
        }
        WireShortcutAction::Cue { list, operation } => {
            let Some(found_list) = context
                .cue_lists
                .iter()
                .find(|candidate| candidate.id == *list)
            else {
                return Err(DeviceRefusal::ShortcutNoList);
            };
            if let WireShortcutCueOperation::Go { cue } = operation {
                let cue = *cue;
                if let Some(cue) = cue.or(found_list.state.standby)
                    && let Some(refusal) =
                        chain_permission_refusal(gate, context.scripts, found_list, cue)
                {
                    return Err(refusal);
                }
            }
        }
        WireShortcutAction::Script { script } => {
            if context
                .scripts
                .iter()
                .any(|candidate| candidate.id == *script)
            {
                let run = vec![WireCueAction::RunScript { script: *script }];
                let list = CueListStatus {
                    id: 0,
                    spec: fm_protocol::CueListSpec {
                        name: String::new(),
                        cues: vec![fm_protocol::WireCue {
                            id: 1,
                            name: String::new(),
                            auto_follow: false,
                            actions: run,
                        }],
                    },
                    state: fm_protocol::CueRunStatus::default(),
                };
                if let Some(refusal) = chain_permission_refusal(gate, context.scripts, &list, 1) {
                    return Err(refusal);
                }
            } else {
                return Err(DeviceRefusal::ShortcutNoScript);
            }
        }
    }
    if let Some(refusal) = value_block(found, value) {
        return Err(refusal);
    }
    Ok(ShortcutFireIntent {
        shortcut,
        targets: WireTargetBindings {
            selected: selected_input.map(WireInputId::from_domain),
            ..WireTargetBindings::default()
        },
        value,
    })
}

/// Resolves an OSC `/freemix/user/<name>` fire through the same gates as a
/// shortcut key.
///
/// # Errors
///
/// Returns [`DeviceRefusal::ShortcutMissing`] for an unknown OSC name, or the
/// same refusals as [`resolve_shortcut_fire`].
pub fn resolve_shortcut_osc_fire(
    gate: ControlGate,
    context: ShortcutFireContext<'_>,
    osc_name: &str,
    selected_input: Option<InputId>,
    value: Option<FireValue>,
) -> Result<ShortcutFireIntent, DeviceRefusal> {
    let found = by_osc(context.shortcuts, osc_name).ok_or(DeviceRefusal::ShortcutMissing)?;
    resolve_shortcut_fire(gate, context, found.id, selected_input, value)
}

/// Shortcut fires are ordered operator commands and never coalesce.
#[must_use]
pub fn coalesce_adjacent_shortcut_fire(
    _tail: &mut ShortcutFireIntent,
    _incoming: &ShortcutFireIntent,
) -> bool {
    false
}

/// Why a draft shortcut's action cannot be saved, if it cannot.
fn shortcut_action_refusal(action: &WireShortcutAction) -> Option<DeviceRefusal> {
    match action {
        WireShortcutAction::Actions(actions) if actions.is_empty() => {
            Some(DeviceRefusal::ShortcutNoActions)
        }
        WireShortcutAction::Actions(actions) if actions.len() > MAX_SHORTCUT_ACTIONS => {
            Some(DeviceRefusal::ShortcutTooManyActions)
        }
        WireShortcutAction::Actions(actions)
            if actions.iter().any(|action| {
                matches!(
                    action,
                    WireCueAction::Wait { .. } | WireCueAction::Delay { .. }
                )
            }) =>
        {
            Some(DeviceRefusal::ShortcutWaits)
        }
        WireShortcutAction::Cue { list: 0, .. } => Some(DeviceRefusal::ShortcutNoList),
        WireShortcutAction::Script { script: 0 } => Some(DeviceRefusal::ShortcutNoScript),
        _ => None,
    }
}

/// The replicated project data a shortcut save validates against.
#[derive(Clone, Copy, Debug)]
pub struct ShortcutSaveContext<'a> {
    pub shortcuts: &'a [ShortcutStatus],
    pub keymap: &'a ConsoleKeymap,
}

/// Validates a shortcut draft against the edit gate, padlock, console keys
/// and project bounds, mirroring the Shortcuts window's Save gate.
///
/// # Errors
///
/// Returns the edit-gate/padlock, reserved-key, taken-key, OSC, action,
/// wire-bound, or project-limit refusal that holds Save.
pub fn validate_shortcut_save(
    gate: ControlGate,
    project_locked: bool,
    context: ShortcutSaveContext<'_>,
    shortcut: u64,
    spec: &ShortcutSpec,
    dirty: bool,
) -> Result<(), DeviceRefusal> {
    if let Some(refusal) = gate.control_refusal(ControlPermission::EditProject) {
        return Err(DeviceRefusal::Session(refusal));
    }
    if project_locked {
        return Err(DeviceRefusal::ProjectLocked);
    }
    if !dirty {
        return Err(DeviceRefusal::ShortcutUnchanged);
    }
    if !shortcut_name_is_valid(&spec.name) {
        return Err(DeviceRefusal::ShortcutInvalidName);
    }
    if spec
        .key
        .as_ref()
        .is_some_and(|key| reserved_by(key, context.keymap).is_some())
    {
        return Err(DeviceRefusal::ShortcutKeyReserved);
    }
    if spec.key.as_ref().is_some_and(|key| {
        context.shortcuts.iter().any(|other| {
            other.id != shortcut
                && other
                    .spec
                    .key
                    .as_ref()
                    .is_some_and(|other_key| other_key.clashes(key))
        })
    }) {
        return Err(DeviceRefusal::ShortcutKeyTaken);
    }
    if spec
        .osc
        .as_deref()
        .is_some_and(|name| !shortcut_osc_is_valid(name))
    {
        return Err(DeviceRefusal::ShortcutOscInvalid);
    }
    if spec.osc.as_deref().is_some_and(|name| {
        context
            .shortcuts
            .iter()
            .any(|other| other.id != shortcut && other.spec.osc.as_deref() == Some(name))
    }) {
        return Err(DeviceRefusal::ShortcutOscTaken);
    }
    if let Some(refusal) = shortcut_action_refusal(&spec.action) {
        return Err(refusal);
    }
    if validate_shortcut_spec(spec).is_err() {
        return Err(DeviceRefusal::ShortcutInvalid);
    }
    if context.shortcuts.len() >= MAX_SHORTCUTS
        && !context.shortcuts.iter().any(|other| other.id == shortcut)
    {
        return Err(DeviceRefusal::ShortcutLimit);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Feedback and lamp state
// ---------------------------------------------------------------------------

/// One overlay channel's lamp state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlayFeedback {
    pub channel: u8,
    pub active: bool,
}

/// One replay player's lamp state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayPlayerLamp {
    pub input: InputId,
    pub playing: bool,
    pub shuttling: bool,
    pub rate_milli: i32,
    pub live: bool,
    pub angle: Option<InputId>,
    pub speed: ReplaySpeed,
}

/// The replay feedback state reduced from one `replay_status` and the
/// desired Program/Preview selection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReplayFeedbackState {
    pub players: Vec<ReplayPlayerLamp>,
    pub sources: Vec<InputId>,
}

impl ReplayFeedbackState {
    /// Builds the feedback state from players and the recorded source order.
    #[must_use]
    pub fn new(players: Vec<ReplayPlayerLamp>, sources: Vec<InputId>) -> Self {
        Self { players, sources }
    }

    fn player_on(&self, bus: Option<InputId>) -> Option<&ReplayPlayerLamp> {
        let bus = bus?;
        self.players.iter().find(|player| player.input == bus)
    }

    fn player_on_other(
        &self,
        bus: Option<InputId>,
        excluded: InputId,
    ) -> Option<&ReplayPlayerLamp> {
        let bus = bus?;
        self.players
            .iter()
            .find(|player| player.input == bus && player.input != excluded)
    }

    /// The console's player: the one on Preview, else Program, else first.
    fn transport_player(
        &self,
        desired_preview: Option<InputId>,
        desired_program: Option<InputId>,
    ) -> Option<&ReplayPlayerLamp> {
        self.player_on(desired_preview)
            .or_else(|| self.player_on(desired_program))
            .or_else(|| self.players.first())
    }

    /// The console's player or, for the second profile, the other player.
    fn transport_player_for(
        &self,
        second: bool,
        desired_preview: Option<InputId>,
        desired_program: Option<InputId>,
    ) -> Option<&ReplayPlayerLamp> {
        let first = self.transport_player(desired_preview, desired_program)?;
        if !second {
            return Some(first);
        }
        self.player_on_other(desired_preview, first.input)
            .or_else(|| self.player_on_other(desired_program, first.input))
            .or_else(|| {
                self.players
                    .iter()
                    .find(|player| player.input != first.input)
            })
    }
}

/// The replicated desired state projected into device feedback lamps.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeviceFeedbackState {
    /// The show's inputs, or `None` before a synchronized view.
    pub inputs: Option<Vec<InputId>>,
    pub desired_program: Option<InputId>,
    pub desired_preview: Option<InputId>,
    pub fade_to_black_active: Option<bool>,
    pub overlays: Vec<OverlayFeedback>,
    pub replay: Option<ReplayFeedbackState>,
    pub monitor_gain_millidb: Option<i32>,
}

impl DeviceFeedbackState {
    /// Projects the replicated view and replay status into lamp state.
    #[must_use]
    pub fn from_view_and_replay(
        view: Option<&ClientView>,
        replay: Option<&ReplayStatusMessage>,
    ) -> Self {
        let Some(view) = view else {
            return Self::default();
        };
        let desired_preview = Some(view.switcher.desired.preview);
        let desired_program = Some(view.switcher.desired.program);
        let replay = replay.map(|status| {
            let players = status
                .players
                .iter()
                .map(|player| ReplayPlayerLamp {
                    input: player.input.to_domain(),
                    playing: player.playing,
                    shuttling: player.shuttling,
                    rate_milli: player.rate_milli,
                    live: player.live,
                    angle: player.angle.map(WireInputId::to_domain),
                    speed: player.speed,
                })
                .collect();
            ReplayFeedbackState::new(players, status.settings.sources.clone())
        });
        Self {
            inputs: Some(view.inputs.clone()),
            desired_program,
            desired_preview,
            fade_to_black_active: Some(view.switcher.desired_fade_to_black.target_active),
            overlays: view
                .desired_overlays
                .iter()
                .map(|overlay| OverlayFeedback {
                    channel: overlay.channel,
                    active: overlay.active,
                })
                .collect(),
            replay,
            monitor_gain_millidb: Some(view.audio_mixer.monitor.gain_millidb),
        }
    }
}

/// The lamp state of one console action: `Some(true)` while it shows an
/// active state, `Some(false)` while it shows an inactive one, `None` when
/// the action has no visible state or the view is not synchronized.
#[must_use]
pub fn action_led(state: &DeviceFeedbackState, action: ConsoleAction) -> Option<bool> {
    let inputs = state.inputs.as_ref()?;
    let input = |n: u8| inputs.get(usize::from(n).checked_sub(1)?).copied();
    match action {
        ConsoleAction::Preview(n) => input(n).map(|input| Some(input) == state.desired_preview),
        ConsoleAction::Take(n) | ConsoleAction::QuickPlay(n) => {
            input(n).map(|input| Some(input) == state.desired_program)
        }
        ConsoleAction::FadeToBlack => state.fade_to_black_active,
        ConsoleAction::Overlay(n) => state
            .overlays
            .iter()
            .find(|overlay| overlay.channel == n)
            .map(|overlay| overlay.active),
        ConsoleAction::ReplayPlayPause => replay_player(state, false).map(|player| player.playing),
        ConsoleAction::ReplayShuttleBack => {
            replay_player(state, false).map(|player| player.shuttling && player.rate_milli < 0)
        }
        ConsoleAction::ReplayShuttleForward => {
            replay_player(state, false).map(|player| player.shuttling && player.rate_milli > 0)
        }
        ConsoleAction::ReplayPlayPauseB => replay_player(state, true).map(|player| player.playing),
        ConsoleAction::ReplayShuttleBackB => {
            replay_player(state, true).map(|player| player.shuttling && player.rate_milli < 0)
        }
        ConsoleAction::ReplayShuttleForwardB => {
            replay_player(state, true).map(|player| player.shuttling && player.rate_milli > 0)
        }
        ConsoleAction::ReplayLive => replay_player(state, false).map(|player| player.live),
        ConsoleAction::ReplayLiveB => replay_player(state, true).map(|player| player.live),
        ConsoleAction::ReplayAngle(slot) => {
            let replay = state.replay.as_ref()?;
            let player =
                replay.transport_player_for(false, state.desired_preview, state.desired_program)?;
            let source = *replay.sources.get(usize::from(slot).checked_sub(1)?)?;
            Some(player.angle == Some(source))
        }
        ConsoleAction::ReplayAngleB(slot) => {
            let replay = state.replay.as_ref()?;
            let player =
                replay.transport_player_for(true, state.desired_preview, state.desired_program)?;
            let source = *replay.sources.get(usize::from(slot).checked_sub(1)?)?;
            Some(player.angle == Some(source))
        }
        ConsoleAction::ReplayPlaySpeed(percent) => {
            let player = replay_player(state, false)?;
            let speed = ReplaySpeed::from_percent(percent)?;
            Some(player.playing && player.speed == speed)
        }
        ConsoleAction::ReplayPlaySpeedB(percent) => {
            let player = replay_player(state, true)?;
            let speed = ReplaySpeed::from_percent(percent)?;
            Some(player.playing && player.speed == speed)
        }
        ConsoleAction::Cut
        | ConsoleAction::Fade
        | ConsoleAction::Favorite(_)
        | ConsoleAction::CueGo
        | ConsoleAction::SlideNext
        | ConsoleAction::SlidePrevious
        | ConsoleAction::ReplayMarkIn
        | ConsoleAction::ReplayMarkOut
        | ConsoleAction::ReplayCapture
        | ConsoleAction::ReplayStepBack
        | ConsoleAction::ReplayStepForward
        | ConsoleAction::ReplayStepBackB
        | ConsoleAction::ReplayStepForwardB => None,
    }
}

fn replay_player(state: &DeviceFeedbackState, second: bool) -> Option<&ReplayPlayerLamp> {
    state.replay.as_ref()?.transport_player_for(
        second,
        state.desired_preview,
        state.desired_program,
    )
}

/// The 0-127 lamp or motor position one continuous value shows for `state`.
#[must_use]
pub fn value_feedback(state: &DeviceFeedbackState, target: MidiValueTarget) -> Option<u8> {
    state.inputs.as_ref()?;
    match target {
        MidiValueTarget::MonitorLevel => state
            .monitor_gain_millidb
            .map(|gain| target.feedback_value(gain)),
    }
}

/// The MIDI lamps the console's bindings show for `state`: action bindings
/// first, then value bindings, each in trigger order. Bindings whose action
/// has no visible state report nothing.
#[must_use]
pub fn midi_feedback(bindings: &MidiBindings, state: &DeviceFeedbackState) -> Vec<MidiFeedback> {
    let mut feedback: Vec<MidiFeedback> = bindings
        .bindings()
        .filter_map(|(trigger, action)| {
            action_led(state, action).map(|lit| MidiFeedback {
                trigger,
                value: if lit { 127 } else { 0 },
            })
        })
        .collect();
    feedback.extend(bindings.value_bindings().filter_map(|(trigger, target)| {
        value_feedback(state, target).map(|value| MidiFeedback { trigger, value })
    }));
    feedback
}

/// Tracks the last MIDI feedback sent so only changed lamps or motor values
/// reach the controllers.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MidiFeedbackTracker {
    sent: Vec<MidiFeedback>,
}

impl MidiFeedbackTracker {
    /// An empty tracker: the first [`Self::changes`] call reports every lamp.
    #[must_use]
    pub const fn new() -> Self {
        Self { sent: Vec::new() }
    }

    /// The feedback items whose value changed since the last call, in
    /// `current` order, then records `current` as sent.
    pub fn changes(&mut self, current: &[MidiFeedback]) -> Vec<MidiFeedback> {
        let mut changes = Vec::new();
        for item in current {
            let differs = self
                .sent
                .iter()
                .find(|old| old.trigger == item.trigger)
                .is_none_or(|old| old.value != item.value);
            if differs {
                changes.push(*item);
            }
        }
        self.sent = current.to_vec();
        changes
    }

    /// The feedback items last reported sent.
    #[must_use]
    pub fn sent(&self) -> &[MidiFeedback] {
        &self.sent
    }
}

// ---------------------------------------------------------------------------
// OSC routes and arguments
// ---------------------------------------------------------------------------

/// A user shortcut's OSC name: 1 to [`MAX_SHORTCUT_OSC_BYTES`] valid name
/// characters, held inline so [`OscAction`] stays `Copy`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OscName {
    bytes: [u8; MAX_SHORTCUT_OSC_BYTES],
    len: u8,
}

impl OscName {
    /// A name accepted by [`shortcut_osc_is_valid`].
    #[must_use]
    pub fn new(name: &str) -> Option<Self> {
        if !shortcut_osc_is_valid(name) {
            return None;
        }
        let mut bytes = [0; MAX_SHORTCUT_OSC_BYTES];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        Some(Self {
            bytes,
            len: u8::try_from(name.len()).ok()?,
        })
    }

    /// The name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // Only ASCII is ever stored.
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or_default()
    }
}

/// The optional 1-based selected input an OSC fire names.
pub type OscSelected = Option<NonZeroU32>;

/// A cue control addressed by a console key or OSC message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OscCueKey {
    /// Fire the standby (or addressed) cue.
    Go,
    /// Move standby to the previous cue.
    Previous,
    /// Move standby past its cue.
    Next,
    /// Stop the list.
    Stop,
    /// Reset the list.
    Reset,
    /// Arm GO using the panel's delay.
    Arm,
    /// Arm GO after this many milliseconds.
    ArmIn(u32),
    /// Drop the armed GO.
    Disarm,
}

/// One decoded OSC ingress action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OscAction {
    /// `/freemix/switcher/preview/<1..=8>`
    SelectPreview(u8),
    /// `/freemix/switcher/cut`
    Cut,
    /// `/freemix/switcher/fade`
    Fade,
    /// `/freemix/switcher/alpha-fade`
    AlphaFade,
    /// `/freemix/switcher/slide`
    Slide,
    /// `/freemix/switcher/zoom`
    Zoom,
    /// `/freemix/switcher/wipe`
    Wipe,
    /// `/freemix/switcher/ftb/<live|black>`
    FadeToBlack { active: bool },
    /// `/freemix/switcher/manual/start/<kind>`
    StartManualTransition(TransitionFavoriteEffect),
    /// `/freemix/switcher/manual/position` with one `i` argument.
    SetManualTransitionPosition(ManualTransitionPosition),
    /// `/freemix/switcher/manual/commit`
    CommitManualTransition,
    /// `/freemix/switcher/manual/cancel`
    CancelManualTransition,
    /// `/freemix/cue/<key>`
    Cue(OscCueKey, OscSelected),
    /// `/freemix/cue/list/<n>/<key>`
    CueList(OscCueKey, NonZeroU32, OscSelected),
    /// `/freemix/cue/list/<n>/cue/<m>/<key>`
    CueAt(OscCueKey, NonZeroU32, NonZeroU32, OscSelected),
    /// `/freemix/user/<name>`
    User(OscName, OscSelected, Option<FireValue>),
    /// `/freemix/page/<input>/<step>`
    Page(NonZeroU32, PagedNavigation),
}

impl OscAction {
    /// The external switcher action this message maps to, for the switcher
    /// and manual-transition families.
    #[must_use]
    pub const fn external_action(self) -> Option<ExternalDeviceAction> {
        Some(match self {
            Self::SelectPreview(number) => ExternalDeviceAction::SelectPreview(number),
            Self::Cut => ExternalDeviceAction::Cut,
            Self::Fade => ExternalDeviceAction::Fade,
            Self::AlphaFade => ExternalDeviceAction::AlphaFade,
            Self::Slide => ExternalDeviceAction::Slide,
            Self::Zoom => ExternalDeviceAction::Zoom,
            Self::Wipe => ExternalDeviceAction::Wipe,
            Self::FadeToBlack { active } => ExternalDeviceAction::FadeToBlack { active },
            Self::StartManualTransition(effect) => {
                ExternalDeviceAction::StartManualTransition(effect)
            }
            Self::SetManualTransitionPosition(position) => {
                ExternalDeviceAction::SetManualTransitionPosition(position)
            }
            Self::CommitManualTransition => ExternalDeviceAction::CommitManualTransition,
            Self::CancelManualTransition => ExternalDeviceAction::CancelManualTransition,
            Self::Cue(..)
            | Self::CueList(..)
            | Self::CueAt(..)
            | Self::User(..)
            | Self::Page(..) => return None,
        })
    }
}

/// Why an OSC datagram did not decode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OscDecodeError {
    /// The datagram's OSC framing, padding, UTF-8, or length is malformed.
    Malformed,
    /// The address or path names no supported route.
    UnsupportedRoute,
    /// The route's type tags or arguments are outside its contract.
    InvalidArgument,
}

fn selected_argument(argument: [u8; 4]) -> Result<OscSelected, OscDecodeError> {
    u32::try_from(i32::from_be_bytes(argument))
        .ok()
        .and_then(NonZeroU32::new)
        .map(Some)
        .ok_or(OscDecodeError::InvalidArgument)
}

fn value_argument(argument: [u8; 4]) -> Result<FireValue, OscDecodeError> {
    FireValue::from_unit(f32::from_be_bytes(argument)).ok_or(OscDecodeError::InvalidArgument)
}

fn padded_string(datagram: &[u8], start: usize) -> Result<(&str, usize), OscDecodeError> {
    let bytes = datagram.get(start..).ok_or(OscDecodeError::Malformed)?;
    let string_length = bytes
        .iter()
        .position(|byte| *byte == 0)
        .ok_or(OscDecodeError::Malformed)?;
    let padded_length = (string_length + 1).next_multiple_of(4);
    let end = start
        .checked_add(padded_length)
        .ok_or(OscDecodeError::Malformed)?;
    let padded = datagram.get(start..end).ok_or(OscDecodeError::Malformed)?;
    if padded[string_length..].iter().any(|byte| *byte != 0) {
        return Err(OscDecodeError::Malformed);
    }
    let value =
        core::str::from_utf8(&padded[..string_length]).map_err(|_| OscDecodeError::Malformed)?;
    Ok((value, end))
}

fn osc_cue_key(kind: &str) -> Option<OscCueKey> {
    match kind {
        "go" => Some(OscCueKey::Go),
        "previous" => Some(OscCueKey::Previous),
        "next" => Some(OscCueKey::Next),
        "stop" => Some(OscCueKey::Stop),
        "reset" => Some(OscCueKey::Reset),
        "arm" => Some(OscCueKey::Arm),
        "disarm" => Some(OscCueKey::Disarm),
        _ => None,
    }
}

fn decode_page(
    path: &str,
    types: &str,
    end: usize,
    datagram: &[u8],
) -> Result<OscAction, OscDecodeError> {
    if types != "," || end != datagram.len() {
        return Err(OscDecodeError::InvalidArgument);
    }
    let (number, step) = path
        .split_once('/')
        .ok_or(OscDecodeError::UnsupportedRoute)?;
    let input = number
        .parse::<u32>()
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or(OscDecodeError::UnsupportedRoute)?;
    let navigation = match step {
        "next" => PagedNavigation::Next,
        "previous" => PagedNavigation::Previous,
        "first" => PagedNavigation::First,
        "last" => PagedNavigation::Last,
        _ => {
            let page = step
                .strip_prefix("goto/")
                .and_then(|page| page.parse::<u32>().ok())
                .filter(|page| *page < MAX_PAGED_PAGES)
                .ok_or(OscDecodeError::InvalidArgument)?;
            PagedNavigation::Goto(page)
        }
    };
    Ok(OscAction::Page(input, navigation))
}

/// Decodes one portable OSC ingress datagram into its action.
///
/// The accepted addresses, type tags and argument bounds mirror the Studio
/// listener's exact contract: switcher preview/cut/fade/effect/FTB/manual
/// actions, cue keys with list/cue addressing and optional selected inputs,
/// user shortcut names with optional selected input and `0.0..=1.0` firing
/// value, and paged navigation.
///
/// # Errors
///
/// Returns [`OscDecodeError::Malformed`] for invalid OSC framing or padded
/// strings, [`OscDecodeError::UnsupportedRoute`] for an unknown address or
/// path, and [`OscDecodeError::InvalidArgument`] for type tags or argument
/// values outside the route's contract.
#[allow(clippy::too_many_lines)] // one arm per OSC address family
pub fn decode_osc(datagram: &[u8]) -> Result<OscAction, OscDecodeError> {
    let (address, type_offset) = padded_string(datagram, 0)?;
    let (types, end) = padded_string(datagram, type_offset)?;
    if address == "/freemix/switcher/manual/position" {
        let argument: [u8; 4] = datagram
            .get(end..)
            .filter(|_| types == ",i")
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or(OscDecodeError::InvalidArgument)?;
        return u16::try_from(i32::from_be_bytes(argument))
            .ok()
            .and_then(ManualTransitionPosition::new)
            .map(OscAction::SetManualTransitionPosition)
            .ok_or(OscDecodeError::InvalidArgument);
    }
    if address == "/freemix/cue/arm" && (types == ",i" || types == ",ii") {
        let arguments = datagram.get(end..).ok_or(OscDecodeError::Malformed)?;
        let (delay, selected) = match (types, arguments.len()) {
            (",i", 4) => (&arguments[..4], None),
            (",ii", 8) => (&arguments[..4], Some(&arguments[4..])),
            _ => return Err(OscDecodeError::InvalidArgument),
        };
        let delay: [u8; 4] = delay
            .try_into()
            .map_err(|_| OscDecodeError::InvalidArgument)?;
        let selected = match selected {
            None => None,
            Some(selected) => selected_argument(
                selected
                    .try_into()
                    .map_err(|_| OscDecodeError::InvalidArgument)?,
            )?,
        };
        return u32::try_from(i32::from_be_bytes(delay))
            .ok()
            .filter(|in_ms| (1..=MAX_CUE_ARM_MS).contains(in_ms))
            .map(|in_ms| OscAction::Cue(OscCueKey::ArmIn(in_ms), selected))
            .ok_or(OscDecodeError::InvalidArgument);
    }
    if let Some(name) = address.strip_prefix(SHORTCUT_OSC_PREFIX) {
        let name = OscName::new(name).ok_or(OscDecodeError::UnsupportedRoute)?;
        let arguments = datagram.get(end..).ok_or(OscDecodeError::Malformed)?;
        let word = |index: usize| -> Result<[u8; 4], OscDecodeError> {
            arguments
                .get(index * 4..index * 4 + 4)
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or(OscDecodeError::InvalidArgument)
        };
        if arguments.len() != 4 * (types.len().saturating_sub(1)) {
            return Err(OscDecodeError::InvalidArgument);
        }
        let (selected, value) = match types {
            "," => (None, None),
            ",i" => (selected_argument(word(0)?)?, None),
            ",f" => (None, Some(value_argument(word(0)?)?)),
            ",if" => (
                selected_argument(word(0)?)?,
                Some(value_argument(word(1)?)?),
            ),
            _ => return Err(OscDecodeError::InvalidArgument),
        };
        return Ok(OscAction::User(name, selected, value));
    }
    if let Some(path) = address.strip_prefix("/freemix/cue/list/") {
        let parse_number = |number: &str| -> Result<NonZeroU32, OscDecodeError> {
            number
                .parse::<u32>()
                .ok()
                .and_then(NonZeroU32::new)
                .ok_or(OscDecodeError::UnsupportedRoute)
        };
        let (number, rest) = path
            .split_once('/')
            .ok_or(OscDecodeError::UnsupportedRoute)?;
        let list = parse_number(number)?;
        let (cue, kind) = match rest.strip_prefix("cue/") {
            Some(rest) => {
                let (number, kind) = rest
                    .split_once('/')
                    .ok_or(OscDecodeError::UnsupportedRoute)?;
                (Some(parse_number(number)?), kind)
            }
            None => (None, rest),
        };
        let key = osc_cue_key(kind).ok_or(OscDecodeError::UnsupportedRoute)?;
        let arguments = datagram.get(end..).ok_or(OscDecodeError::Malformed)?;
        let parse_selected = |bytes: &[u8]| -> Result<NonZeroU32, OscDecodeError> {
            let argument: [u8; 4] = bytes
                .try_into()
                .map_err(|_| OscDecodeError::InvalidArgument)?;
            selected_argument(argument)?.ok_or(OscDecodeError::InvalidArgument)
        };
        let action = |key, selected| match cue {
            Some(cue) => OscAction::CueAt(key, list, cue, selected),
            None => OscAction::CueList(key, list, selected),
        };
        if key == OscCueKey::Go {
            return match (types, arguments.len()) {
                (",", 0) => Ok(action(key, None)),
                (",i", 4) => Ok(action(key, Some(parse_selected(arguments)?))),
                _ => Err(OscDecodeError::InvalidArgument),
            };
        }
        if key == OscCueKey::Arm {
            let (delay, selected) = match (types, arguments.len()) {
                (",", 0) => (None, None),
                (",i", 4) => (Some(&arguments[..4]), None),
                (",ii", 8) => (Some(&arguments[..4]), Some(&arguments[4..])),
                _ => return Err(OscDecodeError::InvalidArgument),
            };
            let key = match delay {
                None => OscCueKey::Arm,
                Some(delay) => {
                    let delay: [u8; 4] = delay
                        .try_into()
                        .map_err(|_| OscDecodeError::InvalidArgument)?;
                    let in_ms = u32::try_from(i32::from_be_bytes(delay))
                        .ok()
                        .filter(|in_ms| (1..=MAX_CUE_ARM_MS).contains(in_ms))
                        .ok_or(OscDecodeError::InvalidArgument)?;
                    OscCueKey::ArmIn(in_ms)
                }
            };
            let selected = selected.map(parse_selected).transpose()?;
            return Ok(action(key, selected));
        }
        if cue.is_some() {
            return Err(OscDecodeError::UnsupportedRoute);
        }
        if types != "," || !arguments.is_empty() {
            return Err(OscDecodeError::InvalidArgument);
        }
        return Ok(action(key, None));
    }
    let selectable = address == "/freemix/cue/go";
    let selected = if selectable && types == ",i" {
        let argument: [u8; 4] = datagram
            .get(end..)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or(OscDecodeError::InvalidArgument)?;
        selected_argument(argument)?
    } else if types != "," || end != datagram.len() {
        return Err(OscDecodeError::InvalidArgument);
    } else {
        None
    };
    if let Some(kind) = address.strip_prefix("/freemix/switcher/manual/start/") {
        return match TransitionFavoriteEffect::from_token(kind) {
            Some(TransitionFavoriteEffect::Cut) | None => Err(OscDecodeError::UnsupportedRoute),
            Some(effect) => Ok(OscAction::StartManualTransition(effect)),
        };
    }
    if let Some(input) = address.strip_prefix("/freemix/switcher/preview/") {
        return match input.as_bytes() {
            [number @ b'1'..=b'8'] => Ok(OscAction::SelectPreview(number - b'0')),
            _ => Err(OscDecodeError::UnsupportedRoute),
        };
    }
    if let Some(page) = address.strip_prefix("/freemix/page/") {
        return decode_page(page, types, end, datagram);
    }
    match address {
        "/freemix/switcher/cut" => Ok(OscAction::Cut),
        "/freemix/switcher/fade" => Ok(OscAction::Fade),
        "/freemix/switcher/alpha-fade" => Ok(OscAction::AlphaFade),
        "/freemix/switcher/slide" => Ok(OscAction::Slide),
        "/freemix/switcher/zoom" => Ok(OscAction::Zoom),
        "/freemix/switcher/wipe" => Ok(OscAction::Wipe),
        "/freemix/switcher/ftb/live" => Ok(OscAction::FadeToBlack { active: false }),
        "/freemix/switcher/ftb/black" => Ok(OscAction::FadeToBlack { active: true }),
        "/freemix/switcher/manual/commit" => Ok(OscAction::CommitManualTransition),
        "/freemix/switcher/manual/cancel" => Ok(OscAction::CancelManualTransition),
        "/freemix/cue/go" => Ok(OscAction::Cue(OscCueKey::Go, selected)),
        "/freemix/cue/previous" => Ok(OscAction::Cue(OscCueKey::Previous, None)),
        "/freemix/cue/next" => Ok(OscAction::Cue(OscCueKey::Next, None)),
        "/freemix/cue/stop" => Ok(OscAction::Cue(OscCueKey::Stop, None)),
        "/freemix/cue/reset" => Ok(OscAction::Cue(OscCueKey::Reset, None)),
        "/freemix/cue/arm" => Ok(OscAction::Cue(OscCueKey::Arm, None)),
        "/freemix/cue/disarm" => Ok(OscAction::Cue(OscCueKey::Disarm, None)),
        _ => Err(OscDecodeError::UnsupportedRoute),
    }
}

/// The input an OSC message numbers: the `number`th input of the bank,
/// 1-based, as `/freemix/switcher/preview/<n>` numbers them.
#[must_use]
pub fn osc_input(inputs: &[InputId], number: NonZeroU32) -> Option<InputId> {
    let index = usize::try_from(number.get() - 1).ok()?;
    inputs.get(index).copied()
}

/// Resolves an OSC fire's optional selected input against the local
/// console's selection: no message argument keeps the local selection; one
/// `i` argument replaces it with the named 1-based input.
///
/// # Errors
///
/// Returns [`DeviceRefusal::Session`] with [`Refusal::NotSynchronized`] when
/// the message names an input before a view exists, or
/// [`DeviceRefusal::UnknownInputSlot`] when it names no bank input.
pub fn resolve_osc_selection(
    inputs: Option<&[InputId]>,
    message_selected: OscSelected,
    local_selected: Option<InputId>,
) -> Result<Option<InputId>, DeviceRefusal> {
    match message_selected {
        None => Ok(local_selected),
        Some(number) => {
            let inputs = inputs.ok_or(DeviceRefusal::Session(Refusal::NotSynchronized))?;
            osc_input(inputs, number)
                .map(Some)
                .ok_or(DeviceRefusal::UnknownInputSlot(number.get()))
        }
    }
}

// ---------------------------------------------------------------------------
// External OSC/device actions
// ---------------------------------------------------------------------------

/// External switcher actions accepted by native Studio ingress.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalDeviceAction {
    /// Select the `n`th input on Preview (1-based).
    SelectPreview(u8),
    /// Immediate Cut transition.
    Cut,
    /// Automatic Fade transition.
    Fade,
    /// Automatic Alpha Fade transition.
    AlphaFade,
    /// Automatic Slide transition.
    Slide,
    /// Automatic Zoom transition.
    Zoom,
    /// Automatic Wipe transition.
    Wipe,
    /// Fade to Black to an explicit target.
    FadeToBlack { active: bool },
    /// Start the manual form of an effect.
    StartManualTransition(TransitionFavoriteEffect),
    /// Move the active manual transition's lever.
    SetManualTransitionPosition(ManualTransitionPosition),
    /// Commit the active manual transition.
    CommitManualTransition,
    /// Cancel the active manual transition.
    CancelManualTransition,
}

/// A resolved external device intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalIntent {
    /// A Preview selection, Cut or Fade.
    Switching(SwitchingIntent),
    /// An automatic transition kind and duration.
    Transition {
        kind: AutoTransitionKind,
        duration_frames: u32,
    },
    /// A Fade-to-Black target change.
    FadeToBlack(FadeToBlackIntent),
    /// A manual T-bar start, lever move, commit, or cancel.
    ManualTransition(ManualTransitionIntent),
}

/// The replicated state and durations an external action resolves against.
#[derive(Clone, Copy, Debug)]
pub struct ExternalResolutionContext<'a> {
    pub inputs: Option<&'a [InputId]>,
    pub desired_fade_to_black: Option<FadeToBlackState>,
    pub desired_manual_transition: ManualTransitionStatus,
    pub transition_duration_frames: u32,
    pub fade_to_black_duration_frames: u32,
}

/// The manual (T-bar) form of a transition effect: a mix, or a Stinger whose
/// clip spans `duration_frames`; Cut has none.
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

/// Resolves one external switcher/manual action against the shared gates and
/// replicated desired state.
///
/// # Errors
///
/// Returns the first session, permission, in-flight, state, unsupported
/// manual-effect, or unknown-input-slot refusal.
#[allow(clippy::too_many_lines)] // one arm per external action family
pub fn resolve_external_action(
    gate: ControlGate,
    context: ExternalResolutionContext<'_>,
    action: ExternalDeviceAction,
) -> Result<ExternalIntent, DeviceRefusal> {
    match action {
        ExternalDeviceAction::SelectPreview(number) => {
            if let Some(refusal) = gate.control_refusal(ControlPermission::SelectPreview) {
                return Err(DeviceRefusal::Session(refusal));
            }
            let inputs = context
                .inputs
                .ok_or(DeviceRefusal::Session(Refusal::NotSynchronized))?;
            let index = usize::from(
                number
                    .checked_sub(1)
                    .ok_or(DeviceRefusal::UnknownInputSlot(u32::from(number)))?,
            );
            let input = *inputs
                .get(index)
                .ok_or(DeviceRefusal::UnknownInputSlot(u32::from(number)))?;
            let intent = gate
                .resolve(Some(inputs), SwitchingIntent::SelectPreview(input))
                .map_err(DeviceRefusal::Session)?;
            Ok(ExternalIntent::Switching(intent))
        }
        ExternalDeviceAction::Cut => gate
            .resolve(context.inputs, SwitchingIntent::Cut)
            .map(ExternalIntent::Switching)
            .map_err(DeviceRefusal::Session),
        ExternalDeviceAction::Fade => gate
            .resolve(
                context.inputs,
                SwitchingIntent::Fade {
                    duration_frames: context.transition_duration_frames,
                },
            )
            .map(ExternalIntent::Switching)
            .map_err(DeviceRefusal::Session),
        ExternalDeviceAction::AlphaFade
        | ExternalDeviceAction::Slide
        | ExternalDeviceAction::Zoom
        | ExternalDeviceAction::Wipe => {
            if let Some(refusal) = gate.control_refusal(ControlPermission::Transition) {
                return Err(DeviceRefusal::Session(refusal));
            }
            let kind = match action {
                ExternalDeviceAction::AlphaFade => AutoTransitionKind::AlphaFade,
                ExternalDeviceAction::Slide => AutoTransitionKind::Slide,
                ExternalDeviceAction::Zoom => AutoTransitionKind::Zoom,
                ExternalDeviceAction::Wipe => AutoTransitionKind::Wipe,
                _ => return Err(DeviceRefusal::Unsupported),
            };
            Ok(ExternalIntent::Transition {
                kind,
                duration_frames: context.transition_duration_frames,
            })
        }
        ExternalDeviceAction::FadeToBlack { active } => {
            let intent = FadeToBlackGate::from_control(gate)
                .resolve(
                    context.desired_fade_to_black,
                    FadeToBlackIntent::Set {
                        active,
                        duration_frames: context.fade_to_black_duration_frames,
                    },
                )
                .map_err(DeviceRefusal::Session)?;
            Ok(ExternalIntent::FadeToBlack(intent))
        }
        ExternalDeviceAction::StartManualTransition(effect) => {
            let kind = manual_kind_for(effect, context.transition_duration_frames)
                .ok_or(DeviceRefusal::Unsupported)?;
            let intent = ManualTransitionGate::from_control(gate)
                .resolve(
                    context.desired_manual_transition,
                    ManualTransitionIntent::Start { kind },
                )
                .map_err(DeviceRefusal::Session)?;
            Ok(ExternalIntent::ManualTransition(intent))
        }
        ExternalDeviceAction::SetManualTransitionPosition(position) => {
            let intent = ManualTransitionGate::from_control(gate)
                .resolve(
                    context.desired_manual_transition,
                    ManualTransitionIntent::SetPosition { position },
                )
                .map_err(DeviceRefusal::Session)?;
            Ok(ExternalIntent::ManualTransition(intent))
        }
        ExternalDeviceAction::CommitManualTransition => {
            let intent = ManualTransitionGate::from_control(gate)
                .resolve(
                    context.desired_manual_transition,
                    ManualTransitionIntent::Commit,
                )
                .map_err(DeviceRefusal::Session)?;
            Ok(ExternalIntent::ManualTransition(intent))
        }
        ExternalDeviceAction::CancelManualTransition => {
            let intent = ManualTransitionGate::from_control(gate)
                .resolve(
                    context.desired_manual_transition,
                    ManualTransitionIntent::Cancel,
                )
                .map_err(DeviceRefusal::Session)?;
            Ok(ExternalIntent::ManualTransition(intent))
        }
    }
}

/// External device intents are ordered operator commands and never coalesce.
#[must_use]
pub fn coalesce_adjacent_external_intent(
    _tail: &mut ExternalIntent,
    _incoming: &ExternalIntent,
) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{
        CueListSpec, CueMute, CueRunStatus, ScriptSpec, WireCue, WireInputTarget, WireTitleFieldId,
    };

    use super::*;
    use crate::switching::{SessionPermissions, StudioConnectionStatus};

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn note(channel: u8, number: u16) -> MidiTrigger {
        MidiTrigger::new(MidiControlKind::Note, channel, number).unwrap()
    }

    fn cc(channel: u8, number: u16) -> MidiTrigger {
        MidiTrigger::new(MidiControlKind::Control, channel, number).unwrap()
    }

    fn hid(device: &str, code: u16) -> HidTrigger {
        HidTrigger::new(device, code).unwrap()
    }

    fn ready_gate(permissions: SessionPermissions, has_view: bool) -> ControlGate {
        ControlGate::new(StudioConnectionStatus::Ready, has_view, permissions)
    }

    fn all_gate() -> ControlGate {
        ready_gate(SessionPermissions::all(), true)
    }

    fn key(name: &str, command: bool, shift: bool, alt: bool) -> WireShortcutKey {
        WireShortcutKey::stroke(name, command, shift, alt)
    }

    fn shortcut(id: u64, name: &str, enabled: bool, action: WireShortcutAction) -> ShortcutStatus {
        ShortcutStatus {
            id,
            spec: ShortcutSpec {
                name: name.to_owned(),
                enabled,
                key: None,
                osc: None,
                action,
            },
        }
    }

    fn preview_action(input: InputId) -> WireCueAction {
        WireCueAction::Preview {
            input: WireInputTarget::Fixed(WireInputId::from_domain(input)),
        }
    }

    fn mute_action() -> WireCueAction {
        WireCueAction::AudioMute {
            input: WireInputTarget::Selected,
            mute: CueMute::Toggle,
        }
    }

    fn title_action(field: u128) -> WireCueAction {
        WireCueAction::TitleText {
            input: WireInputTarget::Selected,
            field: WireTitleFieldId::new(NonZeroU128::new(field).unwrap()),
            text: "Hello".to_owned(),
        }
    }

    #[test]
    fn action_tokens_and_bounds_round_trip() {
        let actions = ConsoleAction::all();
        assert!(actions.iter().all(|action| action.is_valid()));
        for action in &actions {
            assert_eq!(ConsoleAction::from_token(&action.token()), Some(*action));
        }
        for bad in [
            ConsoleAction::Preview(0),
            ConsoleAction::Preview(10),
            ConsoleAction::Take(0),
            ConsoleAction::QuickPlay(10),
            ConsoleAction::Favorite(0),
            ConsoleAction::Favorite(5),
            ConsoleAction::Overlay(0),
            ConsoleAction::Overlay(5),
            ConsoleAction::ReplayAngle(0),
            ConsoleAction::ReplayAngle(9),
            ConsoleAction::ReplayAngleB(9),
            ConsoleAction::ReplayPlaySpeed(0),
            ConsoleAction::ReplayPlaySpeed(30),
            ConsoleAction::ReplayPlaySpeedB(99),
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
        assert_eq!(
            ConsoleAction::from_token("replay_play_speed.75"),
            Some(ConsoleAction::ReplayPlaySpeed(75))
        );
        assert_eq!(ConsoleAction::from_token("warp"), None);
        assert_eq!(ConsoleAction::from_token("preview.10"), None);
    }

    #[test]
    fn keyboard_strokes_parse_and_reserve_console_keys() {
        for stroke in [
            KeyStroke::plain(ConsoleKey::Letter('C')),
            KeyStroke::command(ConsoleKey::Letter('Z')),
            KeyStroke {
                key: ConsoleKey::Function(9),
                command: true,
                shift: true,
                alt: true,
            },
            KeyStroke::shift(ConsoleKey::ArrowLeft),
            KeyStroke::plain(ConsoleKey::Space),
            KeyStroke::alt(ConsoleKey::Letter('J')),
        ] {
            let text = stroke.text();
            assert_eq!(KeyStroke::parse(&text), Some(stroke), "{text}");
        }
        assert_eq!(KeyStroke::parse("Shift+Ctrl+C"), None);
        assert_eq!(KeyStroke::parse("Ctrl+Alt+Shift+C"), None);
        assert_eq!(KeyStroke::parse("Ctrl+"), None);
        assert_eq!(KeyStroke::parse("NoSuchKey"), None);

        let freemix = ConsoleKeymap::freemix();
        let vmix = ConsoleKeymap::vmix();
        for (taken, keys) in [
            (key("B", false, false, false), "B"),
            (key("1", false, false, false), "1"),
            (key("R", true, true, false), "Ctrl+Shift+R"),
            (key("Z", true, false, false), "Ctrl+Z"),
            (key("G", true, true, false), "Ctrl+G"),
            (key("A", true, true, true), "Ctrl+Shift+A"),
            (key("Tab", false, true, false), "Tab"),
            (key("Escape", false, false, false), "Esc"),
            (key("Space", false, false, false), "Space"),
        ] {
            assert_eq!(
                reserved_by(&taken, &freemix).as_deref(),
                Some(keys),
                "{taken:?}"
            );
        }
        for free in [
            key("F9", false, false, false),
            key("B", true, false, false),
            key("B", false, true, false),
            key("9", false, false, false),
            key("R", true, false, false),
            key("J", false, false, true),
        ] {
            assert_eq!(reserved_by(&free, &freemix), None, "{free:?}");
        }
        assert_eq!(
            reserved_by(&key("3", true, false, false), &vmix).as_deref(),
            Some("Ctrl+3")
        );
        assert_eq!(reserved_by(&key("3", true, false, false), &freemix), None);
        assert_eq!(
            reserved_by(&key("F9", false, false, false), &vmix).as_deref(),
            Some("F9")
        );
        // Space and Enter are free for profiles but still reserved for
        // project shortcuts.
        assert_eq!(fixed_console_key(KeyStroke::plain(ConsoleKey::Space)), None);
        assert_eq!(fixed_console_key(KeyStroke::plain(ConsoleKey::Enter)), None);
        assert_eq!(
            fixed_console_key(KeyStroke::plain(ConsoleKey::Letter('C'))),
            None
        );
        assert_eq!(
            fixed_console_key(KeyStroke::command(ConsoleKey::Letter('G'))),
            Some("Ctrl+G")
        );
    }

    #[test]
    fn keymap_profiles_validate_and_edit_bindings() {
        for keymap in [ConsoleKeymap::freemix(), ConsoleKeymap::vmix()] {
            assert_eq!(
                ConsoleKeymap::from_bindings(keymap.bindings().to_vec()),
                Ok(keymap.clone())
            );
            let mut seen = BTreeSet::new();
            for (action, stroke) in keymap.bindings() {
                assert!(action.is_valid(), "{action:?}");
                assert!(seen.insert(*action), "duplicate action {action:?}");
                assert_eq!(keymap.action(*stroke), Some(*action));
                assert_eq!(keymap.owner(*stroke), Some(*action));
                assert_eq!(fixed_console_key(*stroke), None, "{stroke:?}");
            }
        }
        let mut keymap = ConsoleKeymap::freemix();
        assert_eq!(
            keymap.set_key(
                ConsoleAction::Cut,
                Some(KeyStroke::command(ConsoleKey::Letter('G')))
            ),
            Err(KeymapRefusal::Fixed("Ctrl+G"))
        );
        assert_eq!(
            keymap.set_key(
                ConsoleAction::Cut,
                Some(KeyStroke::plain(ConsoleKey::Letter('F')))
            ),
            Err(KeymapRefusal::Taken(ConsoleAction::Fade))
        );
        assert_eq!(
            keymap.set_key(ConsoleAction::Preview(0), None),
            Err(KeymapRefusal::InvalidAction(ConsoleAction::Preview(0)))
        );
        assert_eq!(
            keymap.set_key(
                ConsoleAction::Cut,
                Some(KeyStroke::plain(ConsoleKey::MouseBack))
            ),
            Err(KeymapRefusal::UnsupportedKey)
        );
        // Replacing an action's own key is allowed and keeps action order.
        assert_eq!(
            keymap.set_key(
                ConsoleAction::Cut,
                Some(KeyStroke::plain(ConsoleKey::Letter('X')))
            ),
            Ok(())
        );
        assert_eq!(
            keymap.stroke(ConsoleAction::Cut),
            Some(KeyStroke::plain(ConsoleKey::Letter('X')))
        );
        assert_eq!(
            keymap.action(KeyStroke::plain(ConsoleKey::Letter('C'))),
            None
        );
        assert_eq!(keymap.set_key(ConsoleAction::Cut, None), Ok(()));
        assert_eq!(keymap.stroke(ConsoleAction::Cut), None);
        // Duplicate actions and keys in one binding list are refused.
        let duplicate = vec![
            (
                ConsoleAction::Cut,
                KeyStroke::plain(ConsoleKey::Letter('C')),
            ),
            (
                ConsoleAction::Cut,
                KeyStroke::plain(ConsoleKey::Letter('V')),
            ),
        ];
        assert_eq!(
            ConsoleKeymap::from_bindings(duplicate),
            Err(KeymapRefusal::DuplicateAction(ConsoleAction::Cut))
        );
        let clash = vec![
            (
                ConsoleAction::Cut,
                KeyStroke::plain(ConsoleKey::Letter('C')),
            ),
            (
                ConsoleAction::Fade,
                KeyStroke::plain(ConsoleKey::Letter('C')),
            ),
        ];
        assert_eq!(
            ConsoleKeymap::from_bindings(clash),
            Err(KeymapRefusal::Taken(ConsoleAction::Cut))
        );
    }

    #[test]
    fn midi_triggers_and_bindings_validate() {
        assert_eq!(MidiTrigger::new(MidiControlKind::Note, 0, 60), None);
        assert_eq!(MidiTrigger::new(MidiControlKind::Note, 17, 60), None);
        assert_eq!(MidiTrigger::new(MidiControlKind::Control, 1, 128), None);
        let nrpn = MidiTrigger::new(MidiControlKind::Nrpn, 3, 0x1234).unwrap();
        let rpn = MidiTrigger::new(MidiControlKind::Rpn, 16, 16_383).unwrap();
        assert_eq!(nrpn.token(), "nrpn.3.4660");
        assert_eq!(rpn.token(), "rpn.16.16383");
        for trigger in [note(1, 0), note(16, 127), cc(10, 7), nrpn, rpn] {
            assert_eq!(MidiTrigger::from_token(&trigger.token()), Some(trigger));
            assert!(trigger.is_valid());
        }
        for bad in [
            "note.1",
            "note.01.60",
            "pad.1.60",
            "cc.1.7.0",
            "note.0.1",
            "nrpn.1.16384",
            "rpn.01.1",
            "nrpn.1.1.1",
        ] {
            assert_eq!(MidiTrigger::from_token(bad), None, "{bad}");
        }
        // Public fields can still be invalid; bind rejects them.
        let mut bindings = MidiBindings::default();
        let invalid = MidiTrigger {
            kind: MidiControlKind::Note,
            channel: 0,
            number: 60,
        };
        assert!(!bindings.bind(invalid, ConsoleAction::Cut));
        assert!(!bindings.bind(note(1, 60), ConsoleAction::Preview(0)));

        assert!(bindings.bind(note(1, 60), ConsoleAction::Cut));
        assert!(bindings.bind(cc(10, 7), ConsoleAction::Fade));
        // The pad moves to Fade; Fade's controller and Cut's binding go.
        assert!(bindings.bind(note(1, 60), ConsoleAction::Fade));
        assert_eq!(bindings.action(note(1, 60)), Some(ConsoleAction::Fade));
        assert_eq!(bindings.trigger_of(ConsoleAction::Cut), None);
        assert_eq!(bindings.action(cc(10, 7)), None);
        assert!(bindings.bind(cc(10, 7), ConsoleAction::Preview(2)));
        let entries = bindings.preference_entries();
        assert_eq!(
            entries,
            [
                ("keymap.midi.note.1.60".to_owned(), "fade".to_owned()),
                ("keymap.midi.cc.10.7".to_owned(), "preview.2".to_owned()),
            ]
        );
        let mut read = MidiBindings::default();
        for (key, value) in &entries {
            assert!(read.apply_preference(key, value), "{key}");
        }
        assert_eq!(read, bindings);
        assert!(!read.apply_preference("keymap.midi.note.1.61", "warp"));
        assert!(!read.apply_preference("keymap.midi.drum.1.61", "cut"));
        assert!(MidiBindings::is_preference_key("keymap.midi.value.cc.1.7"));

        // The console keeps at most 64 bindings, values included.
        let mut full = MidiBindings::default();
        for (number, action) in ConsoleAction::all().into_iter().enumerate() {
            let number = u16::try_from(number).unwrap();
            assert_eq!(
                full.bind(note(2, number), action),
                usize::from(number) < MAX_MIDI_BINDINGS
            );
        }
        assert!(!full.bind_value(cc(1, 7), MidiValueTarget::MonitorLevel));

        // Replay transport presets coexist on their own channels.
        let mut transport = MidiBindings::default();
        assert_eq!(transport.bind_replay_transport(), 8);
        assert_eq!(transport.bind_replay_transport_b(), 5);
        assert_eq!(transport.bindings().count(), 13);
        assert_eq!(
            transport.action(note(1, 0)),
            None,
            "note 0 outside the transport range is unbound"
        );
        assert_eq!(
            transport.action(note(1, 36)),
            Some(ConsoleAction::ReplayMarkIn)
        );
        assert_eq!(
            transport.action(note(2, 39)),
            Some(ConsoleAction::ReplayPlayPauseB)
        );
        assert_eq!(transport.bind_replay_transport_b(), 5);
        assert_eq!(transport.bindings().count(), 13);
    }

    #[test]
    fn midi_presses_fire_once_until_released_and_values_round_trip() {
        let mut bindings = MidiBindings::default();
        let input = |trigger, value| MidiInput { trigger, value };
        let pad = note(1, 60);
        let button = cc(1, 20);
        let presses = bindings.presses(&[
            input(pad, 100),
            input(pad, 90),
            input(button, 127),
            input(button, 80),
            input(pad, 0),
            input(pad, 1),
            input(button, 10),
            input(button, 64),
        ]);
        assert_eq!(presses, [pad, button, pad, button]);

        let trigger = cc(1, 7);
        assert!(bindings.bind_value(trigger, MidiValueTarget::MonitorLevel));
        assert_eq!(
            bindings.value_target(trigger),
            Some(MidiValueTarget::MonitorLevel)
        );
        assert_eq!(
            bindings.value_trigger(MidiValueTarget::MonitorLevel),
            Some(trigger)
        );
        let entries = bindings.preference_entries();
        assert_eq!(
            entries,
            [(
                "keymap.midi.value.cc.1.7".to_owned(),
                "monitor_level".to_owned()
            )]
        );
        let mut read = MidiBindings::default();
        for (key, value) in &entries {
            assert!(read.apply_preference(key, value), "{key}");
        }
        assert_eq!(read, bindings);
        // Action and value bindings are exclusive for one control.
        assert!(bindings.bind(trigger, ConsoleAction::Cut));
        assert!(bindings.value_target(trigger).is_none());
        assert!(bindings.bind_value(trigger, MidiValueTarget::MonitorLevel));
        assert!(bindings.action(trigger).is_none());
        assert!(bindings.unbind_value(MidiValueTarget::MonitorLevel));
        assert!(!bindings.unbind_value(MidiValueTarget::MonitorLevel));
    }

    #[test]
    fn hid_triggers_and_bindings_validate() {
        assert_eq!(HidTrigger::new("", 59), None);
        assert_eq!(HidTrigger::new("  ", 59), None);
        assert_eq!(
            HidTrigger::new("d".repeat(MAX_HID_DEVICE_BYTES + 1), 59),
            None
        );
        let trigger = hid("X-keys-18", 59);
        assert_eq!(trigger.token(), "9:X-keys-18.59");
        assert_eq!(
            HidTrigger::from_token(&trigger.token()),
            Some(trigger.clone())
        );
        assert_eq!(HidTrigger::from_token("10:X-keys-18.59"), None);
        assert_eq!(HidTrigger::from_token("9:X-keys-18"), None);
        assert_eq!(HidTrigger::from_token("0:.59"), None);

        let mut bindings = HidBindings::default();
        let blank = HidTrigger {
            device: " ".to_owned(),
            code: 59,
        };
        assert!(!bindings.bind(blank, ConsoleAction::Cut));
        assert!(!bindings.bind(hid("Panel", 59), ConsoleAction::Preview(0)));
        assert!(bindings.bind(trigger.clone(), ConsoleAction::ReplayPlayPause));
        assert!(bindings.bind(hid("X-keys-18", 60), ConsoleAction::Cut));
        let entries = bindings.preference_entries();
        assert_eq!(
            entries,
            [
                (
                    "keymap.hid.9:X-keys-18.59".to_owned(),
                    "replay_play_pause".to_owned()
                ),
                ("keymap.hid.9:X-keys-18.60".to_owned(), "cut".to_owned()),
            ]
        );
        let mut read = HidBindings::default();
        for (key, value) in &entries {
            assert!(read.apply_preference(key, value), "{key}");
        }
        assert_eq!(read, bindings);
        assert!(bindings.bind(hid("X-keys-18", 61), ConsoleAction::Cut));
        assert_eq!(
            bindings.trigger_of(ConsoleAction::Cut),
            Some(&hid("X-keys-18", 61))
        );
        assert!(bindings.unbind(ConsoleAction::Cut));
        assert!(!bindings.unbind(ConsoleAction::Cut));
        assert!(!read.apply_preference("keymap.hid.bad", "cut"));
        assert!(!read.apply_preference("keymap.midi.note.1.60", "cut"));
        assert!(HidBindings::is_preference_key("keymap.hid.9:X.1"));

        let press = HidInput {
            trigger: trigger.clone(),
            pressed: true,
        };
        let mut latched = HidBindings::default();
        assert_eq!(
            latched.presses(std::slice::from_ref(&press)),
            std::slice::from_ref(&trigger)
        );
        assert_eq!(latched.presses(std::slice::from_ref(&press)), []);
        assert_eq!(
            latched.presses(&[HidInput {
                trigger: trigger.clone(),
                pressed: false,
            }]),
            []
        );
        assert_eq!(latched.presses(&[press]), [trigger]);
    }

    #[test]
    fn midi_values_convert_clamp_and_gate_in_order() {
        assert_eq!(midi_to_monitor_gain_millidb(0), MONITOR_MIN_GAIN_MILLIDB);
        assert_eq!(midi_to_monitor_gain_millidb(127), MONITOR_MAX_GAIN_MILLIDB);
        assert_eq!(midi_to_monitor_gain_millidb(200), MONITOR_MAX_GAIN_MILLIDB);
        assert_eq!(
            midi_to_monitor_gain_millidb(64),
            MONITOR_MIN_GAIN_MILLIDB + 64 * 120_000 / 127
        );
        assert_eq!(monitor_gain_to_midi_value(MONITOR_MIN_GAIN_MILLIDB), 0);
        assert_eq!(monitor_gain_to_midi_value(MONITOR_MAX_GAIN_MILLIDB), 127);
        assert_eq!(monitor_gain_to_midi_value(-200_000), 0);
        assert_eq!(monitor_gain_to_midi_value(100_000), 127);
        assert_eq!(monitor_gain_to_midi_value(0), 101);

        let trigger = cc(1, 7);
        let input = MidiInput {
            trigger,
            value: 127,
        };
        let intent =
            resolve_midi_value(all_gate(), MidiValueTarget::MonitorLevel, input, true).unwrap();
        assert_eq!(
            intent,
            ValueIntent::MonitorLevel {
                gain_millidb: MONITOR_MAX_GAIN_MILLIDB,
                muted: true
            }
        );
        assert_eq!(
            intent.audio_mixer_operation(),
            AudioMixerOperation::SetMonitorLevel {
                gain_millidb: MONITOR_MAX_GAIN_MILLIDB,
                muted: true
            }
        );
        assert_eq!(intent.target(), MidiValueTarget::MonitorLevel);

        // Gate order: connection, view, permission.
        let denied = MidiValueTarget::MonitorLevel.permission();
        assert_eq!(
            resolve_midi_value(
                ControlGate::new(
                    StudioConnectionStatus::Disconnected,
                    false,
                    SessionPermissions::none()
                ),
                MidiValueTarget::MonitorLevel,
                input,
                false
            ),
            Err(DeviceRefusal::Session(Refusal::NoConnection))
        );
        assert_eq!(
            resolve_midi_value(
                ready_gate(SessionPermissions::none(), false),
                MidiValueTarget::MonitorLevel,
                input,
                false
            ),
            Err(DeviceRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            resolve_midi_value(
                ready_gate(SessionPermissions::none(), true),
                MidiValueTarget::MonitorLevel,
                input,
                false
            ),
            Err(DeviceRefusal::Session(Refusal::PermissionDenied(denied)))
        );

        // Value intents coalesce latest-wins by target; console actions do not.
        let mut tail = ValueIntent::MonitorLevel {
            gain_millidb: 1,
            muted: false,
        };
        assert!(coalesce_adjacent_value_intent(
            &mut tail,
            &ValueIntent::MonitorLevel {
                gain_millidb: 2,
                muted: true
            }
        ));
        assert_eq!(
            tail,
            ValueIntent::MonitorLevel {
                gain_millidb: 2,
                muted: true
            }
        );
        let mut action = ConsoleAction::Cut;
        assert!(!coalesce_adjacent_console_action(
            &mut action,
            &ConsoleAction::Cut
        ));
        assert!(!coalesce_adjacent_console_intent(
            &mut ConsoleIntent::CueGo,
            &ConsoleIntent::CueGo
        ));
    }

    #[test]
    fn console_actions_gate_in_control_gate_order() {
        for (status, expected) in [
            (
                StudioConnectionStatus::ProtocolMismatch,
                Refusal::ProtocolMismatch,
            ),
            (StudioConnectionStatus::Failed, Refusal::ConnectionFailed),
            (StudioConnectionStatus::Disconnected, Refusal::NoConnection),
            (StudioConnectionStatus::Launching, Refusal::NotReady),
            (StudioConnectionStatus::Connecting, Refusal::NotReady),
            (StudioConnectionStatus::Synchronizing, Refusal::NotReady),
            (StudioConnectionStatus::Backoff, Refusal::NotReady),
        ] {
            let gate = ControlGate::new(status, false, SessionPermissions::none());
            assert_eq!(
                console_action_refusal(gate, ConsoleAction::Cut),
                Some(DeviceRefusal::Session(expected)),
                "{status:?}"
            );
        }
        let gate = ready_gate(SessionPermissions::none(), false);
        assert_eq!(
            console_action_refusal(gate, ConsoleAction::Cut),
            Some(DeviceRefusal::Session(Refusal::NotSynchronized))
        );
        let gate = ready_gate(SessionPermissions::none(), true);
        assert_eq!(
            console_action_refusal(gate, ConsoleAction::Preview(1)),
            Some(DeviceRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::SelectPreview
            )))
        );
        assert_eq!(
            console_action_refusal(gate, ConsoleAction::Take(1)),
            Some(DeviceRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::SelectPreview
            )))
        );
        assert_eq!(
            console_action_refusal(gate, ConsoleAction::Cut),
            Some(DeviceRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
        let preview_only = ready_gate(
            SessionPermissions {
                select_preview: true,
                ..SessionPermissions::none()
            },
            true,
        );
        assert_eq!(
            console_action_refusal(preview_only, ConsoleAction::Preview(1)),
            None
        );
        assert_eq!(
            console_action_refusal(preview_only, ConsoleAction::Take(1)),
            Some(DeviceRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
        let all = all_gate();
        let manual = all.with_manual_transition_in_flight(true);
        assert_eq!(
            console_action_refusal(manual, ConsoleAction::Preview(1)),
            Some(DeviceRefusal::Session(Refusal::ManualTransitionInFlight))
        );
        assert_eq!(
            console_action_refusal(manual, ConsoleAction::Cut),
            Some(DeviceRefusal::Session(Refusal::ManualTransitionInFlight))
        );
        let timed = all.with_transition_in_flight(true);
        assert_eq!(
            console_action_refusal(timed, ConsoleAction::Cut),
            Some(DeviceRefusal::Session(Refusal::TransitionInFlight))
        );
        assert_eq!(
            console_action_refusal(timed, ConsoleAction::Overlay(1)),
            Some(DeviceRefusal::Session(Refusal::TransitionInFlight))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // the complete ordered trace
    fn console_action_trace_is_deterministic_and_ordered() {
        let first = input(1);
        let second = input(2);
        let third = input(3);
        let favorites = [
            TransitionFavoriteStatus {
                effect: TransitionFavoriteEffect::Cut,
                duration_frames: 10,
            },
            TransitionFavoriteStatus {
                effect: TransitionFavoriteEffect::Mix(AutoTransitionKind::Wipe),
                duration_frames: 12,
            },
            TransitionFavoriteStatus {
                effect: TransitionFavoriteEffect::Stinger(WireStingerSlotId::new(2).unwrap()),
                duration_frames: 30,
            },
            TransitionFavoriteStatus {
                effect: TransitionFavoriteEffect::Mix(AutoTransitionKind::CubeZoom),
                duration_frames: 20,
            },
        ];
        let context = ConsoleActionContext {
            inputs: &[first, second, third],
            favorites: &favorites,
            transition_duration_frames: 25,
            fade_to_black_duration_frames: 15,
        };
        let action_sequence = [
            ConsoleAction::Preview(2),
            ConsoleAction::Take(1),
            ConsoleAction::QuickPlay(3),
            ConsoleAction::Cut,
            ConsoleAction::Fade,
            ConsoleAction::FadeToBlack,
            ConsoleAction::Favorite(1),
            ConsoleAction::Favorite(2),
            ConsoleAction::Favorite(3),
            ConsoleAction::Overlay(2),
            ConsoleAction::CueGo,
            ConsoleAction::SlideNext,
            ConsoleAction::ReplayMarkIn,
            ConsoleAction::Preview(9),
            ConsoleAction::Favorite(5),
            ConsoleAction::Preview(0),
        ];
        let trace: Vec<Result<Vec<ConsoleIntent>, DeviceRefusal>> = action_sequence
            .iter()
            .map(|action| resolve_console_action(all_gate(), *action, context))
            .collect();
        assert_eq!(
            trace,
            vec![
                Ok(vec![ConsoleIntent::Switching(
                    SwitchingIntent::SelectPreview(second)
                )]),
                Ok(vec![
                    ConsoleIntent::Switching(SwitchingIntent::SelectPreview(first)),
                    ConsoleIntent::Switching(SwitchingIntent::Cut),
                ]),
                Ok(vec![
                    ConsoleIntent::Switching(SwitchingIntent::SelectPreview(third)),
                    ConsoleIntent::Switching(SwitchingIntent::Fade {
                        duration_frames: 25
                    }),
                ]),
                Ok(vec![ConsoleIntent::Switching(SwitchingIntent::Cut)]),
                Ok(vec![ConsoleIntent::Switching(SwitchingIntent::Fade {
                    duration_frames: 25
                })]),
                Ok(vec![ConsoleIntent::FadeToBlack(
                    FadeToBlackIntent::Toggle {
                        duration_frames: 15
                    }
                )]),
                Ok(vec![ConsoleIntent::Switching(SwitchingIntent::Cut)]),
                Ok(vec![ConsoleIntent::Transition {
                    kind: AutoTransitionKind::Wipe,
                    duration_frames: 12
                }]),
                Ok(vec![ConsoleIntent::Stinger {
                    slot: WireStingerSlotId::new(2).unwrap(),
                    duration_frames: 30
                }]),
                Ok(vec![ConsoleIntent::OverlayToggle { channel: 2 }]),
                Ok(vec![ConsoleIntent::CueGo]),
                Ok(vec![ConsoleIntent::Slide {
                    navigation: PagedNavigation::Next
                }]),
                Ok(vec![ConsoleIntent::Replay {
                    action: ConsoleAction::ReplayMarkIn
                }]),
                Err(DeviceRefusal::UnknownInputSlot(9)),
                Err(DeviceRefusal::InvalidAction(ConsoleAction::Favorite(5))),
                Err(DeviceRefusal::InvalidAction(ConsoleAction::Preview(0))),
            ]
        );
        // Gate refusals precede input-slot validation.
        assert_eq!(
            resolve_console_action(
                ready_gate(SessionPermissions::none(), true),
                ConsoleAction::Preview(9),
                context
            ),
            Err(DeviceRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::SelectPreview
            )))
        );
        let empty_context = ConsoleActionContext {
            inputs: &[],
            favorites: &[],
            ..context
        };
        assert_eq!(
            resolve_console_action(all_gate(), ConsoleAction::Favorite(1), empty_context),
            Err(DeviceRefusal::UnknownFavoriteSlot(1))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // every shortcut family and refusal order
    fn shortcut_fire_gates_and_chain_permissions_against_shared_fields() {
        let scripts = vec![ScriptStatus {
            id: 1,
            spec: ScriptSpec {
                name: "Opening".to_owned(),
                source: "preview 2\n".to_owned(),
            },
            source_hidden: false,
        }];
        let cue_lists = vec![CueListStatus {
            id: 1,
            spec: CueListSpec {
                name: "List".to_owned(),
                cues: vec![
                    WireCue {
                        id: 10,
                        name: "Mute".to_owned(),
                        auto_follow: true,
                        actions: vec![mute_action()],
                    },
                    WireCue {
                        id: 11,
                        name: "Title".to_owned(),
                        auto_follow: false,
                        actions: vec![title_action(1)],
                    },
                ],
            },
            state: CueRunStatus {
                standby: Some(10),
                ..CueRunStatus::default()
            },
        }];
        let first = input(1);
        let shortcuts = vec![
            shortcut(
                1,
                "Mute",
                true,
                WireShortcutAction::Actions(vec![preview_action(first), mute_action()]),
            ),
            shortcut(2, "Opening", true, WireShortcutAction::Script { script: 1 }),
            shortcut(
                3,
                "Disabled",
                false,
                WireShortcutAction::Cue {
                    list: 1,
                    operation: WireShortcutCueOperation::Go { cue: None },
                },
            ),
            shortcut(
                4,
                "Missing list",
                true,
                WireShortcutAction::Cue {
                    list: 99,
                    operation: WireShortcutCueOperation::Go { cue: None },
                },
            ),
            shortcut(
                5,
                "Missing script",
                true,
                WireShortcutAction::Script { script: 99 },
            ),
            shortcut(
                6,
                "Fader",
                true,
                WireShortcutAction::Actions(vec![WireCueAction::AudioGain {
                    input: WireInputTarget::Selected,
                    gain: CueGain::Fired {
                        min: -60_000,
                        max: 0,
                    },
                }]),
            ),
        ];
        let context = ShortcutFireContext {
            shortcuts: &shortcuts,
            cue_lists: &cue_lists,
            scripts: &scripts,
        };
        // Gate order: connection/view/permission/in-flight before per-shortcut
        // checks.
        assert_eq!(
            resolve_shortcut_fire(
                ControlGate::new(
                    StudioConnectionStatus::Disconnected,
                    false,
                    SessionPermissions::none()
                ),
                context,
                999,
                None,
                None
            ),
            Err(DeviceRefusal::ShortcutMissing)
        );
        assert_eq!(
            resolve_shortcut_fire(
                ControlGate::new(
                    StudioConnectionStatus::Disconnected,
                    true,
                    SessionPermissions::all()
                ),
                context,
                1,
                Some(first),
                None
            ),
            Err(DeviceRefusal::Session(Refusal::NoConnection))
        );
        assert_eq!(
            resolve_shortcut_fire(
                ready_gate(SessionPermissions::all(), false),
                context,
                1,
                None,
                None
            ),
            Err(DeviceRefusal::Session(Refusal::NotSynchronized))
        );
        assert_eq!(
            resolve_shortcut_fire(
                ready_gate(
                    SessionPermissions {
                        transition: true,
                        ..SessionPermissions::none()
                    },
                    true
                ),
                context,
                1,
                None,
                None
            ),
            Err(DeviceRefusal::ChainPermission(
                ControlPermission::SelectPreview
            ))
        );
        // Chain order: preview, then audio, then edit; auto-follow joins both
        // cues of the list.
        assert_eq!(
            resolve_shortcut_fire(
                ready_gate(
                    SessionPermissions {
                        transition: true,
                        ..SessionPermissions::none()
                    },
                    true
                ),
                context,
                3,
                None,
                None
            ),
            Err(DeviceRefusal::ShortcutDisabled)
        );
        assert_eq!(
            resolve_shortcut_fire(
                all_gate().with_manual_transition_in_flight(true),
                context,
                3,
                None,
                None
            ),
            Err(DeviceRefusal::Session(Refusal::ManualTransitionInFlight))
        );
        assert_eq!(
            resolve_shortcut_fire(
                ready_gate(
                    SessionPermissions {
                        transition: true,
                        ..SessionPermissions::none()
                    },
                    true
                ),
                context,
                6,
                None,
                None
            ),
            Err(DeviceRefusal::ChainPermission(
                ControlPermission::ControlAudio
            ))
        );
        assert_eq!(
            resolve_shortcut_fire(
                ready_gate(
                    SessionPermissions {
                        transition: true,
                        control_audio: true,
                        ..SessionPermissions::none()
                    },
                    true
                ),
                context,
                6,
                None,
                None
            ),
            Err(DeviceRefusal::ShortcutNeedsValue)
        );
        assert_eq!(
            resolve_shortcut_fire(
                ready_gate(
                    SessionPermissions {
                        transition: true,
                        select_preview: true,
                        ..SessionPermissions::none()
                    },
                    true
                ),
                context,
                2,
                None,
                None
            ),
            Ok(ShortcutFireIntent {
                shortcut: 2,
                targets: WireTargetBindings::default(),
                value: None,
            })
        );
        assert_eq!(
            resolve_shortcut_fire(
                ready_gate(
                    SessionPermissions {
                        transition: true,
                        ..SessionPermissions::none()
                    },
                    true
                ),
                context,
                2,
                None,
                None
            ),
            Err(DeviceRefusal::ChainPermission(
                ControlPermission::SelectPreview
            ))
        );
        // The cue list's GO runs cue 10 and its auto-follow cue 11, so both
        // audio and edit permissions are needed.
        assert_eq!(
            resolve_shortcut_fire(
                ready_gate(
                    SessionPermissions {
                        transition: true,
                        control_audio: true,
                        ..SessionPermissions::none()
                    },
                    true
                ),
                context,
                3,
                None,
                None
            ),
            Err(DeviceRefusal::ShortcutDisabled)
        );
        let mut enabled_cue = shortcuts[2].clone();
        enabled_cue.spec.enabled = true;
        let enabled_shortcuts = vec![enabled_cue];
        let enabled_context = ShortcutFireContext {
            shortcuts: &enabled_shortcuts,
            ..context
        };
        assert_eq!(
            resolve_shortcut_fire(
                ready_gate(
                    SessionPermissions {
                        transition: true,
                        control_audio: true,
                        ..SessionPermissions::none()
                    },
                    true
                ),
                enabled_context,
                3,
                None,
                None
            ),
            Err(DeviceRefusal::ChainPermission(
                ControlPermission::EditProject
            ))
        );
        assert_eq!(
            resolve_shortcut_fire(all_gate(), context, 4, None, None),
            Err(DeviceRefusal::ShortcutNoList)
        );
        assert_eq!(
            resolve_shortcut_fire(all_gate(), context, 5, None, None),
            Err(DeviceRefusal::ShortcutNoScript)
        );

        // Ordered intents carry the selected input and the firing value.
        let value = FireValue::new(500).unwrap();
        assert_eq!(
            resolve_shortcut_fire(all_gate(), context, 6, Some(first), Some(value)),
            Ok(ShortcutFireIntent {
                shortcut: 6,
                targets: WireTargetBindings {
                    selected: Some(WireInputId::from_domain(first)),
                    ..WireTargetBindings::default()
                },
                value: Some(value),
            })
        );
        assert_eq!(
            resolve_shortcut_fire(all_gate(), context, 1, Some(first), None),
            Ok(ShortcutFireIntent {
                shortcut: 1,
                targets: WireTargetBindings {
                    selected: Some(WireInputId::from_domain(first)),
                    ..WireTargetBindings::default()
                },
                value: None,
            })
        );

        // OSC names resolve through the same gates, with an optional
        // selected input and value.
        let mut osc_shortcut = shortcuts.clone();
        osc_shortcut[5].spec.osc = Some("fader".to_owned());
        let osc_context = ShortcutFireContext {
            shortcuts: &osc_shortcut,
            ..context
        };
        assert_eq!(
            resolve_shortcut_osc_fire(all_gate(), osc_context, "unknown", None, None),
            Err(DeviceRefusal::ShortcutMissing)
        );
        assert_eq!(
            resolve_shortcut_osc_fire(all_gate(), osc_context, "fader", None, None),
            Err(DeviceRefusal::ShortcutNeedsValue)
        );
        assert_eq!(
            resolve_shortcut_osc_fire(all_gate(), osc_context, "fader", Some(first), Some(value)),
            Ok(ShortcutFireIntent {
                shortcut: 6,
                targets: WireTargetBindings {
                    selected: Some(WireInputId::from_domain(first)),
                    ..WireTargetBindings::default()
                },
                value: Some(value),
            })
        );
        let mut tail = ShortcutFireIntent {
            shortcut: 1,
            targets: WireTargetBindings::default(),
            value: None,
        };
        assert!(!coalesce_adjacent_shortcut_fire(
            &mut tail,
            &ShortcutFireIntent {
                shortcut: 2,
                targets: WireTargetBindings::default(),
                value: None,
            }
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)] // every Save gate in order
    fn shortcut_save_validates_in_window_order() {
        let keymap = ConsoleKeymap::freemix();
        let shortcuts = vec![
            ShortcutStatus {
                id: 1,
                spec: ShortcutSpec {
                    name: "First".to_owned(),
                    enabled: true,
                    key: Some(key("F9", false, false, false)),
                    osc: Some("lower-third".to_owned()),
                    action: WireShortcutAction::Actions(vec![preview_action(input(1))]),
                },
            },
            ShortcutStatus {
                id: 2,
                spec: ShortcutSpec {
                    name: "Second".to_owned(),
                    enabled: true,
                    key: Some(key("J", false, false, true)),
                    osc: Some("open".to_owned()),
                    action: WireShortcutAction::Actions(vec![preview_action(input(2))]),
                },
            },
        ];
        let base = shortcuts[0].spec.clone();
        let context = ShortcutSaveContext {
            shortcuts: &shortcuts,
            keymap: &keymap,
        };
        assert_eq!(
            validate_shortcut_save(all_gate(), false, context, 1, &base, true),
            Ok(())
        );
        // Edit gate, padlock, dirty, then field checks.
        assert_eq!(
            validate_shortcut_save(
                ready_gate(
                    SessionPermissions {
                        edit_project: false,
                        ..SessionPermissions::all()
                    },
                    true
                ),
                true,
                context,
                1,
                &base,
                false
            ),
            Err(DeviceRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert_eq!(
            validate_shortcut_save(all_gate(), true, context, 1, &base, false),
            Err(DeviceRefusal::ProjectLocked)
        );
        assert_eq!(
            validate_shortcut_save(all_gate(), false, context, 1, &base, false),
            Err(DeviceRefusal::ShortcutUnchanged)
        );
        let with = |edit: &dyn Fn(&mut ShortcutSpec)| {
            let mut spec = base.clone();
            edit(&mut spec);
            spec
        };
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| spec.name = " ".to_owned()),
                true
            ),
            Err(DeviceRefusal::ShortcutInvalidName)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| spec.key = Some(key("B", false, false, false))),
                true
            ),
            Err(DeviceRefusal::ShortcutKeyReserved)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| spec.key = Some(key("C", false, false, false))),
                true
            ),
            Err(DeviceRefusal::ShortcutKeyReserved)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| spec.key = Some(key("J", false, false, true))),
                true
            ),
            Err(DeviceRefusal::ShortcutKeyTaken)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| spec.osc = Some("Open".to_owned())),
                true
            ),
            Err(DeviceRefusal::ShortcutOscInvalid)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| spec.osc = Some("open".to_owned())),
                true
            ),
            Err(DeviceRefusal::ShortcutOscTaken)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| spec.action = WireShortcutAction::Actions(Vec::new())),
                true
            ),
            Err(DeviceRefusal::ShortcutNoActions)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| {
                    spec.action = WireShortcutAction::Actions(vec![
                        preview_action(input(1));
                        MAX_SHORTCUT_ACTIONS + 1
                    ]);
                }),
                true
            ),
            Err(DeviceRefusal::ShortcutTooManyActions)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| {
                    spec.action =
                        WireShortcutAction::Actions(vec![WireCueAction::Delay { millis: 100 }]);
                }),
                true
            ),
            Err(DeviceRefusal::ShortcutWaits)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| {
                    spec.action = WireShortcutAction::Cue {
                        list: 0,
                        operation: WireShortcutCueOperation::Stop,
                    };
                }),
                true
            ),
            Err(DeviceRefusal::ShortcutNoList)
        );
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| spec.action = WireShortcutAction::Script { script: 0 }),
                true
            ),
            Err(DeviceRefusal::ShortcutNoScript)
        );
        // Two Takes fail the protocol's Program-once rule.
        assert_eq!(
            validate_shortcut_save(
                all_gate(),
                false,
                context,
                1,
                &with(&|spec| {
                    spec.action = WireShortcutAction::Actions(vec![
                        WireCueAction::Take {
                            input: None,
                            effect: TransitionFavoriteEffect::Cut,
                            duration_frames: 0,
                        },
                        WireCueAction::Take {
                            input: None,
                            effect: TransitionFavoriteEffect::Cut,
                            duration_frames: 0,
                        },
                    ]);
                }),
                true
            ),
            Err(DeviceRefusal::ShortcutInvalid)
        );
        // Project limit applies only to a new shortcut.
        let shortcut_count = u64::try_from(MAX_SHORTCUTS).unwrap();
        let full: Vec<ShortcutStatus> = (1..=shortcut_count)
            .map(|id| ShortcutStatus {
                id,
                spec: ShortcutSpec {
                    name: format!("Shortcut {id}"),
                    enabled: true,
                    key: None,
                    osc: None,
                    action: WireShortcutAction::Actions(vec![preview_action(input(1))]),
                },
            })
            .collect();
        let full_context = ShortcutSaveContext {
            shortcuts: &full,
            keymap: &keymap,
        };
        let new_spec = ShortcutSpec {
            name: "New".to_owned(),
            enabled: true,
            key: None,
            osc: None,
            action: WireShortcutAction::Actions(vec![preview_action(input(1))]),
        };
        assert_eq!(
            validate_shortcut_save(all_gate(), false, full_context, 99, &new_spec, true),
            Err(DeviceRefusal::ShortcutLimit)
        );
        let existing = &full[0];
        assert_eq!(
            validate_shortcut_save(all_gate(), false, full_context, 1, &existing.spec, true),
            Ok(())
        );
    }

    #[test]
    fn feedback_lamps_follow_desired_state_and_diff_only_changes() {
        let first = input(1);
        let second = input(2);
        let mut bindings = MidiBindings::default();
        let preview_trigger = note(1, 1);
        let take_trigger = note(1, 2);
        let ftb_trigger = note(1, 3);
        let overlay_trigger = note(1, 4);
        let cut_trigger = note(1, 5);
        let motor_trigger = cc(1, 7);
        assert!(bindings.bind(preview_trigger, ConsoleAction::Preview(1)));
        assert!(bindings.bind(take_trigger, ConsoleAction::Take(1)));
        assert!(bindings.bind(ftb_trigger, ConsoleAction::FadeToBlack));
        assert!(bindings.bind(overlay_trigger, ConsoleAction::Overlay(1)));
        assert!(bindings.bind(cut_trigger, ConsoleAction::Cut));
        assert!(bindings.bind_value(motor_trigger, MidiValueTarget::MonitorLevel));

        let mut state = DeviceFeedbackState {
            inputs: Some(vec![first, second]),
            desired_program: Some(first),
            desired_preview: Some(second),
            fade_to_black_active: Some(false),
            overlays: vec![OverlayFeedback {
                channel: 1,
                active: true,
            }],
            replay: None,
            monitor_gain_millidb: Some(0),
        };
        let feedback = midi_feedback(&bindings, &state);
        assert_eq!(
            feedback,
            vec![
                MidiFeedback {
                    trigger: preview_trigger,
                    value: 0
                },
                MidiFeedback {
                    trigger: take_trigger,
                    value: 127
                },
                MidiFeedback {
                    trigger: ftb_trigger,
                    value: 0
                },
                MidiFeedback {
                    trigger: overlay_trigger,
                    value: 127
                },
                // Cut has no visible lamp.
                MidiFeedback {
                    trigger: motor_trigger,
                    value: 101
                },
            ]
        );
        let mut tracker = MidiFeedbackTracker::new();
        assert_eq!(tracker.changes(&feedback), feedback);
        assert_eq!(tracker.changes(&feedback), Vec::new());
        assert_eq!(tracker.sent(), feedback.as_slice());

        state.desired_preview = Some(first);
        state.desired_program = Some(second);
        state.fade_to_black_active = Some(true);
        state.overlays[0].active = false;
        state.monitor_gain_millidb = Some(MONITOR_MAX_GAIN_MILLIDB);
        let changed = midi_feedback(&bindings, &state);
        assert_eq!(changed[0].value, 127);
        assert_eq!(changed[1].value, 0);
        assert_eq!(changed[2].value, 127);
        assert_eq!(changed[3].value, 0);
        assert_eq!(changed[4].value, 127);
        // Only the five changed lamps reach the controllers.
        let mut next = MidiFeedbackTracker::new();
        assert_eq!(next.changes(&feedback).len(), 5);
        assert_eq!(next.changes(&changed), changed);
        // A view-less state reports no lamps or motor position.
        assert!(midi_feedback(&bindings, &DeviceFeedbackState::default()).is_empty());
        assert_eq!(
            value_feedback(
                &DeviceFeedbackState::default(),
                MidiValueTarget::MonitorLevel
            ),
            None
        );
        assert_eq!(
            DeviceFeedbackState::from_view_and_replay(None, None),
            DeviceFeedbackState::default()
        );
        // Motor OK feedback clamps at both ends.
        state.monitor_gain_millidb = Some(MONITOR_MIN_GAIN_MILLIDB);
        assert_eq!(
            midi_feedback(&bindings, &state)
                .last()
                .map(|item| item.value),
            Some(0)
        );
    }

    #[test]
    fn replay_feedback_selects_first_and_second_players() {
        let replay_input_a = input(10);
        let replay_input_b = input(11);
        let angle_a = input(20);
        let angle_b = input(21);
        let state = DeviceFeedbackState {
            inputs: Some(vec![input(1), input(2)]),
            desired_program: Some(input(1)),
            desired_preview: Some(replay_input_a),
            fade_to_black_active: Some(false),
            overlays: Vec::new(),
            replay: Some(ReplayFeedbackState::new(
                vec![
                    ReplayPlayerLamp {
                        input: replay_input_a,
                        playing: true,
                        shuttling: false,
                        rate_milli: 0,
                        live: false,
                        angle: Some(angle_a),
                        speed: ReplaySpeed::Half,
                    },
                    ReplayPlayerLamp {
                        input: replay_input_b,
                        playing: false,
                        shuttling: true,
                        rate_milli: -2_000,
                        live: true,
                        angle: Some(angle_b),
                        speed: ReplaySpeed::Full,
                    },
                ],
                vec![angle_a, angle_b],
            )),
            monitor_gain_millidb: None,
        };
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayPlayPause),
            Some(true)
        );
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayPlayPauseB),
            Some(false)
        );
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayShuttleBack),
            Some(false)
        );
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayShuttleBackB),
            Some(true)
        );
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayShuttleForwardB),
            Some(false)
        );
        assert_eq!(action_led(&state, ConsoleAction::ReplayLive), Some(false));
        assert_eq!(action_led(&state, ConsoleAction::ReplayLiveB), Some(true));
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayAngle(1)),
            Some(true)
        );
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayAngle(2)),
            Some(false)
        );
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayAngleB(2)),
            Some(true)
        );
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayPlaySpeed(50)),
            Some(true)
        );
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayPlaySpeed(100)),
            Some(false)
        );
        assert_eq!(
            action_led(&state, ConsoleAction::ReplayPlaySpeedB(100)),
            Some(false)
        );
        assert_eq!(action_led(&state, ConsoleAction::ReplayAngle(9)), None);
        assert_eq!(action_led(&state, ConsoleAction::ReplayPlaySpeed(30)), None);
    }

    fn message(address: &str) -> Vec<u8> {
        with_types(address, ",", &[])
    }

    fn with_types(address: &str, types: &str, arguments: &[u8]) -> Vec<u8> {
        let mut message = Vec::new();
        push_string(&mut message, address);
        push_string(&mut message, types);
        message.extend_from_slice(arguments);
        message
    }

    fn push_string(message: &mut Vec<u8>, value: &str) {
        message.extend_from_slice(value.as_bytes());
        message.push(0);
        while !message.len().is_multiple_of(4) {
            message.push(0);
        }
    }

    fn malformed_padding() -> Vec<u8> {
        let mut message = message("/freemix/switcher/cut");
        message[23] = 1;
        message
    }

    fn trailing_bytes() -> Vec<u8> {
        let mut message = message("/freemix/switcher/cut");
        message.extend_from_slice(&[0; 4]);
        message
    }

    #[test]
    fn osc_decoder_accepts_only_the_exact_action_contract() {
        for input in 1..=PREVIEW_OSC_INPUTS {
            let address = format!("/freemix/switcher/preview/{input}");
            assert_eq!(
                decode_osc(&message(&address)),
                Ok(OscAction::SelectPreview(input))
            );
        }
        let cases = [
            ("/freemix/switcher/cut", OscAction::Cut),
            ("/freemix/switcher/fade", OscAction::Fade),
            ("/freemix/switcher/alpha-fade", OscAction::AlphaFade),
            ("/freemix/switcher/slide", OscAction::Slide),
            ("/freemix/switcher/zoom", OscAction::Zoom),
            ("/freemix/switcher/wipe", OscAction::Wipe),
            (
                "/freemix/switcher/ftb/live",
                OscAction::FadeToBlack { active: false },
            ),
            (
                "/freemix/switcher/ftb/black",
                OscAction::FadeToBlack { active: true },
            ),
            (
                "/freemix/switcher/manual/commit",
                OscAction::CommitManualTransition,
            ),
            (
                "/freemix/switcher/manual/cancel",
                OscAction::CancelManualTransition,
            ),
        ];
        for (address, action) in cases {
            assert_eq!(decode_osc(&message(address)), Ok(action), "{address}");
        }
        for (address, action) in [
            (
                "/freemix/page/3/next",
                OscAction::Page(NonZeroU32::new(3).unwrap(), PagedNavigation::Next),
            ),
            (
                "/freemix/page/12/previous",
                OscAction::Page(NonZeroU32::new(12).unwrap(), PagedNavigation::Previous),
            ),
            (
                "/freemix/page/1/first",
                OscAction::Page(NonZeroU32::new(1).unwrap(), PagedNavigation::First),
            ),
            (
                "/freemix/page/8/last",
                OscAction::Page(NonZeroU32::new(8).unwrap(), PagedNavigation::Last),
            ),
            (
                "/freemix/page/2/goto/7",
                OscAction::Page(NonZeroU32::new(2).unwrap(), PagedNavigation::Goto(7)),
            ),
        ] {
            assert_eq!(decode_osc(&message(address)), Ok(action), "{address}");
        }
        for address in [
            "/freemix/page/0/next",
            "/freemix/page/3",
            "/freemix/page/3/",
            "/freemix/page/3/Next",
            "/freemix/page/3/goto",
            "/freemix/page/3/goto/10000",
            "/freemix/page/3/goto/-1",
            "/freemix/page/3/next/1",
        ] {
            assert!(decode_osc(&message(address)).is_err(), "{address}");
        }
        assert!(
            decode_osc(&with_types(
                "/freemix/page/3/next",
                ",i",
                &1_i32.to_be_bytes()
            ))
            .is_err()
        );
    }

    #[test]
    fn osc_decoder_accepts_user_shortcut_names_and_values() {
        let longest = "a".repeat(MAX_SHORTCUT_OSC_BYTES);
        for name in ["lower-third", "s_1", "9", longest.as_str()] {
            let Ok(OscAction::User(decoded, None, None)) =
                decode_osc(&message(&format!("/freemix/user/{name}")))
            else {
                panic!("{name} was not decoded");
            };
            assert_eq!(decoded.as_str(), name);
        }
        let too_long = format!("/freemix/user/{longest}a");
        for datagram in [
            message("/freemix/user/"),
            message("/freemix/user/Intro"),
            message("/freemix/user/in/tro"),
            message("/freemix/user/in tro"),
            message(&too_long),
            with_types("/freemix/user/intro", ",i", &0_i32.to_be_bytes()),
            with_types("/freemix/user/intro", ",i", &(-1_i32).to_be_bytes()),
            with_types("/freemix/user/intro", ",i", &[0, 0, 1]),
            with_types("/freemix/user/intro", ",ii", &[0, 0, 0, 1, 0, 0, 0, 1]),
            with_types("/freemix/user/intro", ",f", &1.5_f32.to_be_bytes()),
            with_types("/freemix/user/intro", ",f", &(-0.1_f32).to_be_bytes()),
            with_types("/freemix/user/intro", ",f", &f32::NAN.to_be_bytes()),
            with_types("/freemix/user/intro", ",f", &[0, 0, 0]),
            with_types("/freemix/user/intro", ",fi", &[0; 8]),
            with_types("/freemix/user/intro", ",ff", &[0; 8]),
            with_types("/freemix/user/intro", ",if", &3_i32.to_be_bytes()),
        ] {
            assert!(decode_osc(&datagram).is_err());
        }
        let Ok(OscAction::User(name, selected, None)) = decode_osc(&with_types(
            "/freemix/user/intro",
            ",i",
            &3_i32.to_be_bytes(),
        )) else {
            panic!("a fire with a selected input was not decoded");
        };
        assert_eq!(name.as_str(), "intro");
        assert_eq!(selected, NonZeroU32::new(3));

        let Ok(OscAction::User(_, None, value)) = decode_osc(&with_types(
            "/freemix/user/intro",
            ",f",
            &0.25_f32.to_be_bytes(),
        )) else {
            panic!("a fire with a value was not decoded");
        };
        assert_eq!(value, FireValue::new(250));
        let mut both = 2_i32.to_be_bytes().to_vec();
        both.extend_from_slice(&1.0_f32.to_be_bytes());
        let Ok(OscAction::User(_, selected, value)) =
            decode_osc(&with_types("/freemix/user/intro", ",if", &both))
        else {
            panic!("a fire with selection and value was not decoded");
        };
        assert_eq!(selected, NonZeroU32::new(2));
        assert_eq!(value, FireValue::new(1_000));
    }

    #[test]
    #[allow(clippy::too_many_lines)] // top-level, list and cue addressing
    fn osc_decoder_accepts_cue_keys_and_list_and_cue_addressing() {
        for (address, key) in [
            ("/freemix/cue/go", OscCueKey::Go),
            ("/freemix/cue/previous", OscCueKey::Previous),
            ("/freemix/cue/next", OscCueKey::Next),
            ("/freemix/cue/stop", OscCueKey::Stop),
            ("/freemix/cue/reset", OscCueKey::Reset),
            ("/freemix/cue/arm", OscCueKey::Arm),
            ("/freemix/cue/disarm", OscCueKey::Disarm),
        ] {
            assert_eq!(decode_osc(&message(address)), Ok(OscAction::Cue(key, None)));
        }
        assert_eq!(
            decode_osc(&with_types(
                "/freemix/cue/arm",
                ",i",
                &30_000_i32.to_be_bytes()
            )),
            Ok(OscAction::Cue(OscCueKey::ArmIn(30_000), None))
        );
        let input = NonZeroU32::new(2);
        assert_eq!(
            decode_osc(&with_types("/freemix/cue/go", ",i", &2_i32.to_be_bytes())),
            Ok(OscAction::Cue(OscCueKey::Go, input))
        );
        let mut arguments = 30_000_i32.to_be_bytes().to_vec();
        arguments.extend_from_slice(&2_i32.to_be_bytes());
        assert_eq!(
            decode_osc(&with_types("/freemix/cue/arm", ",ii", &arguments)),
            Ok(OscAction::Cue(OscCueKey::ArmIn(30_000), input))
        );
        let longest = i32::try_from(MAX_CUE_ARM_MS).unwrap();
        for datagram in [
            with_types("/freemix/cue/arm", ",i", &0_i32.to_be_bytes()),
            with_types("/freemix/cue/arm", ",i", &(-5_i32).to_be_bytes()),
            with_types("/freemix/cue/arm", ",i", &(longest + 1).to_be_bytes()),
            with_types("/freemix/cue/arm", ",f", &[0, 0, 0, 0]),
            with_types("/freemix/cue/arm", ",i", &[0, 0, 1]),
            with_types("/freemix/cue/go", ",i", &0_i32.to_be_bytes()),
            with_types("/freemix/cue/go", ",ii", &[0, 0, 0, 1, 0, 0, 0, 1]),
            with_types("/freemix/cue/next", ",i", &[0, 0, 0, 1]),
            with_types("/freemix/cue/arm", ",ii", &[0, 0, 0, 1, 0, 0, 0, 0]),
            with_types("/freemix/cue/arm", ",ii", &[0, 0, 0, 1, 0, 0, 0]),
            message("/freemix/cue/GO"),
            message("/freemix/cue"),
        ] {
            assert!(decode_osc(&datagram).is_err());
        }

        let list = NonZeroU32::new(2).unwrap();
        for (address, key) in [
            ("/freemix/cue/list/2/go", OscCueKey::Go),
            ("/freemix/cue/list/2/previous", OscCueKey::Previous),
            ("/freemix/cue/list/2/next", OscCueKey::Next),
            ("/freemix/cue/list/2/stop", OscCueKey::Stop),
            ("/freemix/cue/list/2/reset", OscCueKey::Reset),
            ("/freemix/cue/list/2/arm", OscCueKey::Arm),
            ("/freemix/cue/list/2/disarm", OscCueKey::Disarm),
        ] {
            assert_eq!(
                decode_osc(&message(address)),
                Ok(OscAction::CueList(key, list, None)),
                "{address}"
            );
        }
        assert_eq!(
            decode_osc(&with_types(
                "/freemix/cue/list/2/go",
                ",i",
                &3_i32.to_be_bytes()
            )),
            Ok(OscAction::CueList(OscCueKey::Go, list, NonZeroU32::new(3)))
        );
        assert_eq!(
            decode_osc(&with_types(
                "/freemix/cue/list/2/arm",
                ",i",
                &30_000_i32.to_be_bytes()
            )),
            Ok(OscAction::CueList(OscCueKey::ArmIn(30_000), list, None))
        );
        for datagram in [
            message("/freemix/cue/list/0/go"),
            message("/freemix/cue/list/x/go"),
            message("/freemix/cue/list/2/GO"),
            message("/freemix/cue/list/2"),
            message("/freemix/cue/list/2/next/extra"),
            with_types("/freemix/cue/list/2/next", ",i", &[0, 0, 0, 1]),
            with_types("/freemix/cue/list/2/go", ",ii", &[0, 0, 0, 1, 0, 0, 0, 1]),
            with_types("/freemix/cue/list/2/arm", ",i", &0_i32.to_be_bytes()),
            with_types("/freemix/cue/list/2/arm", ",f", &[0, 0, 0, 0]),
        ] {
            assert!(decode_osc(&datagram).is_err());
        }

        let cue = NonZeroU32::new(5).unwrap();
        assert_eq!(
            decode_osc(&message("/freemix/cue/list/2/cue/5/go")),
            Ok(OscAction::CueAt(OscCueKey::Go, list, cue, None))
        );
        assert_eq!(
            decode_osc(&message("/freemix/cue/list/2/cue/5/arm")),
            Ok(OscAction::CueAt(OscCueKey::Arm, list, cue, None))
        );
        let mut arguments = 30_000_i32.to_be_bytes().to_vec();
        arguments.extend_from_slice(&3_i32.to_be_bytes());
        assert_eq!(
            decode_osc(&with_types(
                "/freemix/cue/list/2/cue/5/arm",
                ",ii",
                &arguments
            )),
            Ok(OscAction::CueAt(
                OscCueKey::ArmIn(30_000),
                list,
                cue,
                NonZeroU32::new(3)
            ))
        );
        for datagram in [
            message("/freemix/cue/list/2/cue/0/go"),
            message("/freemix/cue/list/2/cue/x/go"),
            message("/freemix/cue/list/2/cue/5/next"),
            message("/freemix/cue/list/2/cue/5/stop"),
            message("/freemix/cue/list/2/cue/5"),
            with_types(
                "/freemix/cue/list/2/cue/5/go",
                ",ii",
                &[0, 0, 0, 1, 0, 0, 0, 1],
            ),
        ] {
            assert!(decode_osc(&datagram).is_err());
        }
    }

    #[test]
    fn osc_decoder_bounds_manual_transitions_and_rejects_framing() {
        assert_eq!(
            decode_osc(&message("/freemix/switcher/manual/start/cube_zoom")),
            Ok(OscAction::StartManualTransition(
                TransitionFavoriteEffect::Mix(AutoTransitionKind::CubeZoom)
            ))
        );
        assert_eq!(
            decode_osc(&message("/freemix/switcher/manual/start/stinger_2")),
            Ok(OscAction::StartManualTransition(
                TransitionFavoriteEffect::Stinger(WireStingerSlotId::new(2).unwrap())
            ))
        );
        assert_eq!(
            decode_osc(&with_types(
                "/freemix/switcher/manual/position",
                ",i",
                &2_500_i32.to_be_bytes()
            )),
            Ok(OscAction::SetManualTransitionPosition(
                ManualTransitionPosition::new(2_500).unwrap()
            ))
        );
        for datagram in [
            message("/freemix/switcher/manual/start/cut"),
            message("/freemix/switcher/manual/start/FADE"),
            message("/freemix/switcher/manual/position"),
            with_types(
                "/freemix/switcher/manual/position",
                ",i",
                &10_001_i32.to_be_bytes(),
            ),
            with_types(
                "/freemix/switcher/manual/position",
                ",i",
                &(-1_i32).to_be_bytes(),
            ),
            with_types("/freemix/switcher/manual/position", ",f", &[0, 0, 0, 0]),
            with_types("/freemix/switcher/manual/position", ",i", &[0, 0, 0]),
        ] {
            assert!(decode_osc(&datagram).is_err());
        }
        let mut bundle = b"#bundle\0".to_vec();
        bundle.extend_from_slice(&[0; 8]);
        for datagram in [
            bundle,
            message("/freemix/switcher/preview/0"),
            message("/freemix/switcher/preview/9"),
            message("/freemix/switcher/CUT"),
            with_types("/freemix/switcher/cut", ",i", &[0, 0, 0, 1]),
            malformed_padding(),
            trailing_bytes(),
            vec![b'/'; 129],
        ] {
            assert!(decode_osc(&datagram).is_err());
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // every external action family
    fn osc_selection_and_external_actions_resolve_with_gates() {
        let first = input(1);
        let second = input(2);
        let inputs = [first, second];
        assert_eq!(osc_input(&inputs, NonZeroU32::new(1).unwrap()), Some(first));
        assert_eq!(
            osc_input(&inputs, NonZeroU32::new(2).unwrap()),
            Some(second)
        );
        assert_eq!(osc_input(&inputs, NonZeroU32::new(3).unwrap()), None);
        assert_eq!(
            resolve_osc_selection(Some(&inputs), None, Some(first)),
            Ok(Some(first))
        );
        assert_eq!(
            resolve_osc_selection(Some(&inputs), NonZeroU32::new(2), Some(first)),
            Ok(Some(second))
        );
        assert_eq!(
            resolve_osc_selection(Some(&inputs), NonZeroU32::new(3), Some(first)),
            Err(DeviceRefusal::UnknownInputSlot(3))
        );
        assert_eq!(
            resolve_osc_selection(None, NonZeroU32::new(1), None),
            Err(DeviceRefusal::Session(Refusal::NotSynchronized))
        );

        let live = FadeToBlackState {
            target_active: false,
            position: fm_protocol::FadeToBlackPosition::LIVE,
        };
        let context = ExternalResolutionContext {
            inputs: Some(&inputs),
            desired_fade_to_black: Some(live),
            desired_manual_transition: ManualTransitionStatus::Inactive,
            transition_duration_frames: 25,
            fade_to_black_duration_frames: 15,
        };
        assert_eq!(
            resolve_external_action(all_gate(), context, ExternalDeviceAction::SelectPreview(2)),
            Ok(ExternalIntent::Switching(SwitchingIntent::SelectPreview(
                second
            )))
        );
        assert_eq!(
            resolve_external_action(all_gate(), context, ExternalDeviceAction::Cut),
            Ok(ExternalIntent::Switching(SwitchingIntent::Cut))
        );
        assert_eq!(
            resolve_external_action(all_gate(), context, ExternalDeviceAction::Fade),
            Ok(ExternalIntent::Switching(SwitchingIntent::Fade {
                duration_frames: 25
            }))
        );
        assert_eq!(
            resolve_external_action(all_gate(), context, ExternalDeviceAction::AlphaFade),
            Ok(ExternalIntent::Transition {
                kind: AutoTransitionKind::AlphaFade,
                duration_frames: 25
            })
        );
        assert_eq!(
            resolve_external_action(
                all_gate(),
                context,
                ExternalDeviceAction::FadeToBlack { active: true }
            ),
            Ok(ExternalIntent::FadeToBlack(FadeToBlackIntent::Set {
                active: true,
                duration_frames: 15
            }))
        );
        let denied = ready_gate(
            SessionPermissions {
                transition: false,
                ..SessionPermissions::all()
            },
            true,
        );
        assert_eq!(
            resolve_external_action(denied, context, ExternalDeviceAction::Cut),
            Err(DeviceRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
        assert_eq!(
            resolve_external_action(
                ControlGate::new(
                    StudioConnectionStatus::Disconnected,
                    true,
                    SessionPermissions::all()
                ),
                context,
                ExternalDeviceAction::SelectPreview(9)
            ),
            Err(DeviceRefusal::Session(Refusal::NoConnection))
        );
        assert_eq!(
            resolve_external_action(all_gate(), context, ExternalDeviceAction::SelectPreview(9)),
            Err(DeviceRefusal::UnknownInputSlot(9))
        );
        assert_eq!(
            resolve_external_action(
                all_gate(),
                context,
                ExternalDeviceAction::StartManualTransition(TransitionFavoriteEffect::Mix(
                    AutoTransitionKind::Wipe
                ))
            ),
            Ok(ExternalIntent::ManualTransition(
                ManualTransitionIntent::Start {
                    kind: ManualTransitionKind::Wipe
                }
            ))
        );
        assert_eq!(
            resolve_external_action(
                all_gate(),
                context,
                ExternalDeviceAction::StartManualTransition(TransitionFavoriteEffect::Cut)
            ),
            Err(DeviceRefusal::Unsupported)
        );
        let active = ManualTransitionStatus::Active(crate::ActiveManualTransition {
            kind: ManualTransitionKind::Wipe,
            from: first,
            to: second,
            interval_start: ManualTransitionPosition::new(8_000).unwrap(),
            position: ManualTransitionPosition::new(5_000).unwrap(),
        });
        let active_context = ExternalResolutionContext {
            desired_manual_transition: active,
            ..context
        };
        assert_eq!(
            resolve_external_action(
                all_gate(),
                active_context,
                ExternalDeviceAction::SetManualTransitionPosition(
                    ManualTransitionPosition::new(2_000).unwrap()
                )
            ),
            Ok(ExternalIntent::ManualTransition(
                ManualTransitionIntent::SetPosition {
                    position: ManualTransitionPosition::new(2_000).unwrap()
                }
            ))
        );
        assert_eq!(
            resolve_external_action(
                all_gate(),
                context,
                ExternalDeviceAction::CommitManualTransition
            ),
            Err(DeviceRefusal::Session(Refusal::NoManualActive))
        );
        assert_eq!(
            resolve_external_action(
                all_gate().with_manual_transition_in_flight(true),
                context,
                ExternalDeviceAction::StartManualTransition(TransitionFavoriteEffect::Mix(
                    AutoTransitionKind::Fade
                ))
            ),
            Err(DeviceRefusal::Session(Refusal::ManualTransitionInFlight))
        );
        // Decoded OSC switcher actions map onto the external family;
        // cue/user/page remain their own routes.
        assert_eq!(
            OscAction::Cut.external_action(),
            Some(ExternalDeviceAction::Cut)
        );
        assert_eq!(
            decode_osc(&message("/freemix/switcher/ftb/black"))
                .unwrap()
                .external_action(),
            Some(ExternalDeviceAction::FadeToBlack { active: true })
        );
        let Ok(OscAction::User(name, None, None)) = decode_osc(&message("/freemix/user/intro"))
        else {
            panic!("user route did not decode");
        };
        assert_eq!(name.as_str(), "intro");
        assert_eq!(OscAction::User(name, None, None).external_action(), None);
        let mut tail = ExternalIntent::Switching(SwitchingIntent::Cut);
        assert!(!coalesce_adjacent_external_intent(
            &mut tail,
            &ExternalIntent::Switching(SwitchingIntent::Cut)
        ));
    }

    #[test]
    fn refusal_messages_use_typed_keys() {
        assert_eq!(
            DeviceRefusal::Session(Refusal::PermissionDenied(ControlPermission::Transition))
                .message(),
            Msg::ReasonNoTransition
        );
        assert_eq!(
            DeviceRefusal::ChainPermission(ControlPermission::ControlAudio).message(),
            Msg::CueReasonChainAudio
        );
        assert_eq!(
            DeviceRefusal::ShortcutNeedsValue.english(),
            Msg::UserShortcutReasonNeedsValue.en()
        );
        assert_eq!(
            KeymapRefusal::Fixed("Ctrl+G").message(),
            Msg::KeyProfilesFixed
        );
        assert_eq!(
            KeymapRefusal::Taken(ConsoleAction::Cut).message(),
            Msg::KeyProfilesTaken
        );
    }
}
