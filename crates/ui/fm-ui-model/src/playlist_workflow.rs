//! Playlist workflow and presentation helpers (OR-015).
//!
//! The playlist tab's entry form, duration/timecode parsing, row roles and
//! countdowns, transport availability, list edits, and transition wording
//! live here so any shell can produce identical playlist intents.

use core::time::Duration;
use std::time::Instant;

use fm_protocol::{
    MAX_PLAYLIST_ENTRIES, MAX_PLAYLIST_ENTRY_FRAMES, MAX_PLAYLIST_TRANSITION_FRAMES,
    PlaylistEntrySpec, PlaylistLoopMode, PlaylistRunState, PlaylistTransitionKind, WireInputId,
};
use fm_types::{FrameRate, InputId};

use crate::PlaylistStatus;
use crate::i18n::{Arg, Locale, Msg};
use crate::playback_workflow::{PlaybackRefusal, PlaylistEdit as ListEdit, PlaylistIntent};

/// The entry on air: playing or paused.
#[must_use]
pub const fn on_air_entry(playlist: &PlaylistStatus) -> Option<u64> {
    match playlist.state {
        PlaylistRunState::Playing { entry, .. } | PlaylistRunState::Paused { entry, .. } => {
            Some(entry)
        }
        _ => None,
    }
}

/// The list position of entry `id`, when present.
#[must_use]
pub fn index_of(playlist: &PlaylistStatus, id: u64) -> Option<usize> {
    playlist.entries.iter().position(|entry| entry.id == id)
}

/// The entry that goes on air when the current one ends (or, for an armed
/// playlist, when it starts), following the loop mode. `None` when the
/// playlist ends after the on-air entry or is not running.
#[must_use]
pub fn next_entry(playlist: &PlaylistStatus) -> Option<u64> {
    let entries = &playlist.entries;
    match playlist.state {
        PlaylistRunState::Armed {
            from: Some(from), ..
        } => Some(from),
        PlaylistRunState::Armed { from: None, .. } => entries
            .iter()
            .find(|entry| entry.enabled)
            .map(|entry| entry.id),
        PlaylistRunState::Playing { entry, .. } | PlaylistRunState::Paused { entry, .. } => {
            let index = index_of(playlist, entry)?;
            match playlist.loop_mode {
                PlaylistLoopMode::One if entries[index].enabled => Some(entry),
                PlaylistLoopMode::All => entries[index + 1..]
                    .iter()
                    .chain(&entries[..=index])
                    .find(|candidate| candidate.enabled)
                    .map(|candidate| candidate.id),
                PlaylistLoopMode::Off | PlaylistLoopMode::One => entries[index + 1..]
                    .iter()
                    .find(|candidate| candidate.enabled)
                    .map(|candidate| candidate.id),
            }
        }
        PlaylistRunState::Stopped | PlaylistRunState::Finished { .. } => None,
    }
}

/// How one row is highlighted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryRole {
    /// On air (red), playing or paused.
    OnAir,
    /// Goes on air next (green).
    Next,
    Idle,
}

/// The role of entry `id` in `playlist`.
#[must_use]
pub fn entry_role(playlist: &PlaylistStatus, id: u64) -> EntryRole {
    if on_air_entry(playlist) == Some(id) {
        EntryRole::OnAir
    } else if next_entry(playlist) == Some(id) {
        EntryRole::Next
    } else {
        EntryRole::Idle
    }
}

/// The countdown the tab shows, in frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Countdown {
    /// Frames left of the on-air entry, out of its `duration`.
    Remaining { frames: u64, duration: u64 },
    /// Frames until an armed playlist puts its first entry on air.
    StartsIn(u64),
}

/// The countdown at engine frame `now`: a playing entry counts down from
/// its start, a paused one holds, and an armed playlist counts to its start.
#[must_use]
pub fn countdown(playlist: &PlaylistStatus, now: u64) -> Option<Countdown> {
    let duration =
        |entry: u64| index_of(playlist, entry).map(|index| playlist.entries[index].duration_frames);
    match playlist.state {
        PlaylistRunState::Playing {
            entry,
            started_frame,
            ..
        } => {
            let duration = duration(entry)?;
            let end = started_frame.saturating_add(duration);
            Some(Countdown::Remaining {
                frames: end.saturating_sub(now).min(duration),
                duration,
            })
        }
        PlaylistRunState::Paused {
            entry,
            elapsed_frames,
            ..
        } => {
            let duration = duration(entry)?;
            Some(Countdown::Remaining {
                frames: duration.saturating_sub(elapsed_frames),
                duration,
            })
        }
        PlaylistRunState::Armed { start_frame, .. } => {
            Some(Countdown::StartsIn(start_frame.saturating_sub(now)))
        }
        PlaylistRunState::Stopped | PlaylistRunState::Finished { .. } => None,
    }
}

/// The engine frame `elapsed` after `anchor_frame` at `rate`.
#[must_use]
pub fn estimated_frame(anchor_frame: u64, elapsed: Duration, rate: FrameRate) -> u64 {
    let frames = elapsed.as_nanos() * u128::from(rate.numerator())
        / (u128::from(rate.denominator()) * 1_000_000_000);
    anchor_frame.saturating_add(u64::try_from(frames).unwrap_or(u64::MAX))
}

/// Whole frames per timecode second: the rate rounded up (30 for 29.97).
#[must_use]
pub fn nominal_fps(rate: FrameRate) -> u64 {
    u64::from(rate.numerator())
        .div_ceil(u64::from(rate.denominator()))
        .max(1)
}

/// Formats a frame count as non-drop `HH:MM:SS:FF` at the nominal rate.
/// Hours grow past 99 instead of wrapping; rates above 100 fps use three
/// frame digits.
#[must_use]
pub fn timecode(frames: u64, rate: FrameRate) -> String {
    let fps = nominal_fps(rate);
    let width = if fps > 100 { 3 } else { 2 };
    let seconds = frames / fps;
    format!(
        "{:02}:{:02}:{:02}:{:0width$}",
        seconds / 3_600,
        seconds / 60 % 60,
        seconds % 60,
        frames % fps
    )
}

/// Formats a countdown: the timecode of the frames left, with a leading
/// minus.
///
/// Convention: as in broadcast playout clocks, time still to run is signed
/// negative and a duration is unsigned. Every countdown on the tab uses this
/// one form: the status card's `REMAINING` (and `STARTS IN`) clock and the
/// on-air row read the same `-HH:MM:SS:FF`, while entry durations, the
/// card's `of HH:MM:SS:FF`, and the form's duration field never carry a
/// sign.
#[must_use]
pub fn countdown_timecode(frames: u64, rate: FrameRate) -> String {
    format!("-{}", timecode(frames, rate))
}

/// Parses an operator duration: `SS` (any number of seconds), `MM:SS`,
/// `HH:MM:SS`, or `HH:MM:SS:FF`, at the nominal rate. Returns `None`
/// unless it is between one frame and [`MAX_PLAYLIST_ENTRY_FRAMES`].
#[must_use]
pub fn parse_duration(text: &str, rate: FrameRate) -> Option<u64> {
    let parts = text
        .trim()
        .split(':')
        .map(|part| {
            (!part.is_empty() && part.len() <= 12 && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse::<u64>().ok())
                .flatten()
        })
        .collect::<Option<Vec<_>>>()?;
    let fps = nominal_fps(rate);
    let (hours, minutes, seconds, frames) = match parts[..] {
        [seconds] => (0, 0, seconds, 0),
        [minutes, seconds] => (0, minutes, seconds, 0),
        [hours, minutes, seconds] => (hours, minutes, seconds, 0),
        [hours, minutes, seconds, frames] => (hours, minutes, seconds, frames),
        _ => return None,
    };
    if (parts.len() > 1 && seconds >= 60) || (parts.len() > 2 && minutes >= 60) || frames >= fps {
        return None;
    }
    let total = hours
        .checked_mul(3_600)?
        .checked_add(minutes.checked_mul(60)?)?
        .checked_add(seconds)?
        .checked_mul(fps)?
        .checked_add(frames)?;
    (1..=MAX_PLAYLIST_ENTRY_FRAMES)
        .contains(&total)
        .then_some(total)
}

/// The transition frames an entry carries: zero for a cut, otherwise
/// `frames` clamped to the protocol bound and the entry's duration.
#[must_use]
pub fn transition_frames_for(kind: PlaylistTransitionKind, frames: u32, duration: u64) -> u32 {
    if kind == PlaylistTransitionKind::Cut {
        return 0;
    }
    let longest = u32::try_from(duration)
        .unwrap_or(u32::MAX)
        .min(MAX_PLAYLIST_TRANSITION_FRAMES);
    frames.clamp(1, longest.max(1))
}

/// An unused entry identifier: one past the largest, or the smallest free
/// one once the largest is `u64::MAX`.
#[must_use]
pub fn new_entry_id(entries: &[PlaylistEntrySpec]) -> u64 {
    match entries.iter().map(|entry| entry.id).max() {
        None => 1,
        Some(u64::MAX) => (1..u64::MAX)
            .find(|id| entries.iter().all(|entry| entry.id != *id))
            .unwrap_or(1),
        Some(largest) => largest + 1,
    }
}

/// The catalog word for a transition kind.
#[must_use]
pub const fn transition_label(kind: PlaylistTransitionKind) -> &'static str {
    match kind {
        PlaylistTransitionKind::Cut => Msg::TransitionCut.en(),
        PlaylistTransitionKind::Fade => Msg::TransitionFade.en(),
        PlaylistTransitionKind::AlphaFade => Msg::TransitionAlphaFade.en(),
        PlaylistTransitionKind::Wipe => Msg::TransitionWipe.en(),
        PlaylistTransitionKind::Slide => Msg::TransitionSlide.en(),
        PlaylistTransitionKind::Zoom => Msg::TransitionZoom.en(),
        PlaylistTransitionKind::Stinger => Msg::TransitionStingerName.en(),
    }
}

/// Every playlist transition kind, in picker order.
pub const TRANSITIONS: [PlaylistTransitionKind; 7] = [
    PlaylistTransitionKind::Cut,
    PlaylistTransitionKind::Fade,
    PlaylistTransitionKind::AlphaFade,
    PlaylistTransitionKind::Wipe,
    PlaylistTransitionKind::Slide,
    PlaylistTransitionKind::Zoom,
    PlaylistTransitionKind::Stinger,
];

/// `Cut`, or `Fade 15 fr`, in the console language.
#[must_use]
pub fn entry_transition_text(l: Locale, entry: &PlaylistEntrySpec) -> String {
    let name = if entry.transition == PlaylistTransitionKind::Stinger {
        l.format(
            Msg::TransitionStinger,
            &[(
                "slot",
                Arg::Count(u64::from(entry.stinger_slot.unwrap_or(1))),
            )],
        )
    } else {
        l.tr(transition_label(entry.transition)).to_owned()
    };
    if entry.transition == PlaylistTransitionKind::Cut {
        name
    } else {
        l.format(
            Msg::PlaylistTransitionFrames,
            &[
                ("transition", Arg::Str(&name)),
                ("frames", Arg::Count(u64::from(entry.transition_frames))),
            ],
        )
    }
}

/// Each transport key's intent, or why it is unavailable.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransportAvailability {
    pub start: Result<PlaylistIntent, &'static str>,
    pub stop: Result<PlaylistIntent, &'static str>,
    /// Pause while playing, Resume while paused.
    pub pause_resume: Result<PlaylistIntent, &'static str>,
    pub previous: Result<PlaylistIntent, &'static str>,
    pub next: Result<PlaylistIntent, &'static str>,
}

/// The transport keys for `playlist` under the session `block`.
#[must_use]
pub fn transport_availability(
    playlist: &PlaylistStatus,
    block: Option<&'static str>,
) -> TransportAvailability {
    let resolve = |intent: PlaylistIntent| -> Result<PlaylistIntent, &'static str> {
        if let Some(reason) = block {
            return Err(reason);
        }
        intent
            .validate_against(playlist)
            .map_err(PlaybackRefusal::english)?;
        Ok(intent)
    };
    let phase = crate::playback_workflow::PlaylistPhase::of(playlist.state);
    let pause_resume = if phase == crate::playback_workflow::PlaylistPhase::Paused {
        PlaylistIntent::Resume
    } else {
        PlaylistIntent::Pause
    };
    TransportAvailability {
        start: resolve(PlaylistIntent::Start { from: None }),
        stop: resolve(PlaylistIntent::Stop),
        pause_resume: resolve(pause_resume),
        previous: resolve(PlaylistIntent::Previous),
        next: resolve(PlaylistIntent::Next),
    }
}

/// A row's play key: Jump while an entry is on air, Start from the entry
/// while stopped or finished.
///
/// # Errors
///
/// Returns why the key is unavailable: the session `block`, a disabled or
/// already on-air entry, or an armed playlist.
pub fn row_take(
    playlist: &PlaylistStatus,
    id: u64,
    block: Option<&'static str>,
) -> Result<PlaylistIntent, &'static str> {
    if let Some(reason) = block {
        return Err(reason);
    }
    let intent = match crate::playback_workflow::PlaylistPhase::of(playlist.state) {
        crate::playback_workflow::PlaylistPhase::Stopped
        | crate::playback_workflow::PlaylistPhase::Finished => {
            PlaylistIntent::Start { from: Some(id) }
        }
        crate::playback_workflow::PlaylistPhase::Armed
        | crate::playback_workflow::PlaylistPhase::Playing
        | crate::playback_workflow::PlaylistPhase::Paused => PlaylistIntent::Jump { entry: id },
    };
    intent
        .validate_against(playlist)
        .map_err(PlaybackRefusal::english)?;
    Ok(intent)
}

/// The `playlist_set` an edit sends, or why it cannot.
///
/// # Errors
///
/// Returns `block` when set, and a reason for a move past either end, an
/// unknown entry, or an unchanged loop mode.
pub fn list_edit(
    playlist: &PlaylistStatus,
    edit: ListEdit,
    block: Option<&'static str>,
) -> Result<PlaylistIntent, &'static str> {
    if let Some(reason) = block {
        return Err(reason);
    }
    edit.apply(playlist).map_err(PlaybackRefusal::english)
}

/// The entry form under the list: a new entry, or one loaded for update.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryForm {
    /// The entry being edited; `None` adds a new one.
    pub editing: Option<u64>,
    pub input: Option<InputId>,
    /// Duration text as typed (see [`parse_duration`]).
    pub duration: String,
    /// Follow the input's media length instead of the typed duration.
    pub follow_media: bool,
    pub transition: PlaylistTransitionKind,
    /// Transition frames for every kind but Cut.
    pub transition_frames: u32,
    /// The Stinger slot (`1..=8`) a Stinger transition takes.
    pub stinger_slot: u8,
    pub enabled: bool,
}

impl EntryForm {
    /// A ten-second cut with half-second transition frames ready for Fade.
    #[must_use]
    pub fn new(rate: FrameRate) -> Self {
        let fps = nominal_fps(rate);
        Self {
            editing: None,
            input: None,
            duration: timecode(10 * fps, rate),
            follow_media: false,
            transition: PlaylistTransitionKind::Cut,
            transition_frames: u32::try_from(fps.div_ceil(2)).unwrap_or(15),
            stinger_slot: 1,
            enabled: true,
        }
    }

    /// The form loaded with one entry's values for update.
    #[must_use]
    pub fn load(entry: &PlaylistEntrySpec, rate: FrameRate) -> Self {
        let defaults = Self::new(rate);
        Self {
            editing: Some(entry.id),
            input: Some(entry.input.to_domain()),
            duration: timecode(entry.duration_frames, rate),
            follow_media: entry.follow_media,
            transition: entry.transition,
            transition_frames: if entry.transition == PlaylistTransitionKind::Cut {
                defaults.transition_frames
            } else {
                entry.transition_frames
            },
            stinger_slot: entry.stinger_slot.unwrap_or(1),
            enabled: entry.enabled,
        }
    }

    /// The entry these values describe under `id`.
    ///
    /// # Errors
    ///
    /// Returns why the form is incomplete: no input, or an invalid duration.
    pub fn spec(&self, id: u64, rate: FrameRate) -> Result<PlaylistEntrySpec, &'static str> {
        let input = self.input.ok_or(Msg::PlaylistReasonNoInput.en())?;
        let duration_frames =
            parse_duration(&self.duration, rate).ok_or(Msg::PlaylistReasonInvalid.en())?;
        Ok(PlaylistEntrySpec {
            id,
            input: WireInputId::from_domain(input),
            duration_frames,
            follow_media: self.follow_media,
            transition: self.transition,
            transition_frames: transition_frames_for(
                self.transition,
                self.transition_frames,
                duration_frames,
            ),
            stinger_slot: (self.transition == PlaylistTransitionKind::Stinger)
                .then_some(self.stinger_slot),
            enabled: self.enabled,
        })
    }

    /// The `playlist_set` that appends this entry.
    ///
    /// # Errors
    ///
    /// Returns `block`, a full playlist, or an incomplete form.
    pub fn add_intent(
        &self,
        playlist: &PlaylistStatus,
        rate: FrameRate,
        block: Option<&'static str>,
    ) -> Result<PlaylistIntent, &'static str> {
        if let Some(reason) = block {
            return Err(reason);
        }
        if playlist.entries.len() >= MAX_PLAYLIST_ENTRIES {
            return Err(PlaybackRefusal::PlaylistFull.english());
        }
        let mut entries = playlist.entries.clone();
        entries.push(self.spec(new_entry_id(&entries), rate)?);
        let intent = PlaylistIntent::Set {
            loop_mode: playlist.loop_mode,
            entries,
        };
        intent
            .validate_against(playlist)
            .map_err(PlaybackRefusal::english)?;
        Ok(intent)
    }

    /// The `playlist_set` that replaces the edited entry in place.
    ///
    /// # Errors
    ///
    /// Returns `block`, no edited entry, an incomplete form, or unchanged
    /// values.
    pub fn update_intent(
        &self,
        playlist: &PlaylistStatus,
        rate: FrameRate,
        block: Option<&'static str>,
    ) -> Result<PlaylistIntent, &'static str> {
        if let Some(reason) = block {
            return Err(reason);
        }
        let index = self
            .editing
            .and_then(|id| index_of(playlist, id))
            .ok_or(Msg::ReasonStateDisallows.en())?;
        let entry = self.spec(playlist.entries[index].id, rate)?;
        if entry == playlist.entries[index] {
            return Err(Msg::PlaylistReasonNoChange.en());
        }
        let mut entries = playlist.entries.clone();
        entries[index] = entry;
        let intent = PlaylistIntent::Set {
            loop_mode: playlist.loop_mode,
            entries,
        };
        intent
            .validate_against(playlist)
            .map_err(PlaybackRefusal::english)?;
        Ok(intent)
    }
}

/// When Studio first saw a playlist status, for the countdown.
#[derive(Clone, Debug, Eq, PartialEq)]
struct PlaylistAnchor {
    frame: u64,
    state: PlaylistRunState,
    at: Instant,
}

/// The Playlist tab's local state: the selected row, the entry form, the
/// countdown anchor and pending form focus.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlaylistPanelState {
    /// The selected entry id, if any.
    pub selected: Option<u64>,
    /// The entry form currently shown.
    pub form: Option<EntryForm>,
    anchor: Option<PlaylistAnchor>,
    /// Move keyboard focus to the form's first field on the next draw.
    pub focus_form: bool,
}

impl PlaylistPanelState {
    /// Re-anchors the countdown whenever the replicated status changes and
    /// drops a selection whose entry is gone.
    pub fn sync(&mut self, playlist: Option<&PlaylistStatus>, now: Instant) {
        let Some(playlist) = playlist else {
            self.anchor = None;
            return;
        };
        if self
            .anchor
            .as_ref()
            .is_none_or(|anchor| anchor.frame != playlist.frame || anchor.state != playlist.state)
        {
            self.anchor = Some(PlaylistAnchor {
                frame: playlist.frame,
                state: playlist.state,
                at: now,
            });
        }
        if self
            .selected
            .is_some_and(|selected| index_of(playlist, selected).is_none())
        {
            self.selected = None;
            if let Some(form) = &mut self.form {
                form.editing = None;
            }
        }
    }

    /// Selects `entry`, loads it into the form, and moves keyboard focus to
    /// the form's first field so the operator can edit it from the keyboard.
    pub fn select(&mut self, entry: &PlaylistEntrySpec, rate: FrameRate) {
        self.selected = Some(entry.id);
        self.form = Some(EntryForm::load(entry, rate));
        self.focus_form = true;
    }

    /// The engine frame now, extrapolated from the anchor.
    #[must_use]
    pub fn now_frame(&self, rate: FrameRate, now: Instant) -> Option<u64> {
        self.anchor.as_ref().map(|anchor| {
            estimated_frame(anchor.frame, now.saturating_duration_since(anchor.at), rate)
        })
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use super::*;
    use crate::i18n::Language;

    const ES: Locale = Locale::new(Language::Spanish);

    fn rate() -> FrameRate {
        FrameRate::new(25, 1).unwrap()
    }

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn entry(id: u64, input_value: u128, duration: u64, enabled: bool) -> PlaylistEntrySpec {
        PlaylistEntrySpec {
            id,
            input: WireInputId::from_domain(input(input_value)),
            duration_frames: duration,
            follow_media: false,
            transition: if id.is_multiple_of(2) {
                PlaylistTransitionKind::Fade
            } else {
                PlaylistTransitionKind::Cut
            },
            transition_frames: if id.is_multiple_of(2) { 12 } else { 0 },
            stinger_slot: None,
            enabled,
        }
    }

    /// Entries 1 (Camera, 10 s), 2 (Slides, 5 s, Fade 12), 3 (skipped), 4.
    fn list(loop_mode: PlaylistLoopMode, state: PlaylistRunState) -> PlaylistStatus {
        PlaylistStatus {
            frame: 100,
            loop_mode,
            entries: vec![
                entry(1, 1, 250, true),
                entry(2, 2, 125, true),
                entry(3, 1, 50, false),
                entry(4, 2, 75, true),
            ],
            state,
        }
    }

    const fn playing(entry: u64, started_frame: u64) -> PlaylistRunState {
        PlaylistRunState::Playing {
            entry,
            take: 1,
            cycle: 0,
            started_frame,
        }
    }

    #[test]
    fn timecode_and_durations_use_the_nominal_rate() {
        assert_eq!(timecode(0, rate()), "00:00:00:00");
        assert_eq!(timecode(25 * 3_661 + 7, rate()), "01:01:01:07");
        let ntsc = FrameRate::new(30_000, 1_001).unwrap();
        assert_eq!(nominal_fps(ntsc), 30);
        assert_eq!(timecode(30 * 60 + 29, ntsc), "00:01:00:29");
        assert_eq!(
            timecode(125, FrameRate::new(120, 1).unwrap()),
            "00:00:01:005"
        );

        assert_eq!(parse_duration("10", rate()), Some(250));
        assert_eq!(parse_duration(" 1:30 ", rate()), Some(90 * 25));
        assert_eq!(parse_duration("01:00:00", rate()), Some(3_600 * 25));
        assert_eq!(parse_duration("00:00:01:12", rate()), Some(37));
        assert_eq!(parse_duration("90", rate()), Some(90 * 25));
        for invalid in [
            "",
            "0",
            "1:60",
            "1:60:00",
            "00:00:00:25",
            "a",
            "1::2",
            "-1",
            "1:2:3:4:5",
        ] {
            assert_eq!(parse_duration(invalid, rate()), None, "{invalid:?}");
        }
        assert_eq!(
            parse_duration(&timecode(MAX_PLAYLIST_ENTRY_FRAMES, rate()), rate()),
            Some(MAX_PLAYLIST_ENTRY_FRAMES)
        );
        assert_eq!(
            parse_duration(&timecode(MAX_PLAYLIST_ENTRY_FRAMES + 1, rate()), rate()),
            None
        );

        assert_eq!(
            transition_frames_for(PlaylistTransitionKind::Cut, 30, 250),
            0
        );
        assert_eq!(
            transition_frames_for(PlaylistTransitionKind::Fade, 30, 10),
            10
        );
        assert_eq!(
            transition_frames_for(PlaylistTransitionKind::Wipe, 0, 250),
            1
        );
        assert_eq!(
            transition_frames_for(PlaylistTransitionKind::Zoom, u32::MAX, u64::MAX),
            MAX_PLAYLIST_TRANSITION_FRAMES
        );
    }

    #[test]
    fn countdown_runs_while_playing_holds_while_paused_and_counts_to_a_start() {
        let playlist = list(PlaylistLoopMode::Off, playing(2, 100));
        assert_eq!(
            countdown(&playlist, 100),
            Some(Countdown::Remaining {
                frames: 125,
                duration: 125
            })
        );
        assert_eq!(
            countdown(&playlist, 200),
            Some(Countdown::Remaining {
                frames: 25,
                duration: 125
            })
        );
        // Past the boundary it rests at zero; before the start it is full.
        assert_eq!(
            countdown(&playlist, 400),
            Some(Countdown::Remaining {
                frames: 0,
                duration: 125
            })
        );
        assert_eq!(
            countdown(&playlist, 50),
            Some(Countdown::Remaining {
                frames: 125,
                duration: 125
            })
        );
        let paused = list(
            PlaylistLoopMode::Off,
            PlaylistRunState::Paused {
                entry: 1,
                take: 1,
                cycle: 0,
                elapsed_frames: 50,
            },
        );
        assert_eq!(
            countdown(&paused, 10_000),
            Some(Countdown::Remaining {
                frames: 200,
                duration: 250
            })
        );
        let armed = list(
            PlaylistLoopMode::Off,
            PlaylistRunState::Armed {
                start_frame: 130,
                from: None,
            },
        );
        assert_eq!(countdown(&armed, 100), Some(Countdown::StartsIn(30)));
        assert_eq!(
            countdown(&list(PlaylistLoopMode::Off, PlaylistRunState::Stopped), 0),
            None
        );

        let start = Duration::from_secs(1);
        assert_eq!(estimated_frame(100, start, rate()), 125);
        assert_eq!(
            estimated_frame(0, start, FrameRate::new(30_000, 1_001).unwrap()),
            29
        );
    }

    #[test]
    fn roles_mark_the_on_air_entry_and_the_next_by_loop_mode() {
        let off = list(PlaylistLoopMode::Off, playing(2, 0));
        assert_eq!(entry_role(&off, 2), EntryRole::OnAir);
        // The disabled entry 3 is skipped.
        assert_eq!(next_entry(&off), Some(4));
        assert_eq!(entry_role(&off, 4), EntryRole::Next);
        assert_eq!(entry_role(&off, 1), EntryRole::Idle);
        let last = list(PlaylistLoopMode::Off, playing(4, 0));
        assert_eq!(next_entry(&last), None);
        assert_eq!(
            next_entry(&list(PlaylistLoopMode::All, playing(4, 0))),
            Some(1)
        );
        assert_eq!(
            next_entry(&list(PlaylistLoopMode::One, playing(4, 0))),
            Some(4)
        );
        let armed = |from| {
            list(
                PlaylistLoopMode::Off,
                PlaylistRunState::Armed {
                    start_frame: 0,
                    from,
                },
            )
        };
        assert_eq!(next_entry(&armed(None)), Some(1));
        assert_eq!(next_entry(&armed(Some(4))), Some(4));
        assert_eq!(
            next_entry(&list(
                PlaylistLoopMode::All,
                PlaylistRunState::Finished { last: Some(4) }
            )),
            None
        );
    }

    #[test]
    fn transport_follows_the_engine_rules_and_the_session_gate() {
        let stopped = list(PlaylistLoopMode::Off, PlaylistRunState::Stopped);
        let keys = transport_availability(&stopped, None);
        assert_eq!(keys.start, Ok(PlaylistIntent::Start { from: None }));
        assert_eq!(keys.stop, Err(Msg::PlaylistReasonNotOnAir.en()));
        assert_eq!(keys.pause_resume, Err(Msg::PlaylistReasonNotOnAir.en()));
        assert_eq!(keys.next, Err(Msg::PlaylistReasonNotOnAir.en()));

        let first = list(PlaylistLoopMode::Off, playing(1, 0));
        let keys = transport_availability(&first, None);
        assert_eq!(keys.start, Err(Msg::PlaylistReasonActive.en()));
        assert_eq!(keys.stop, Ok(PlaylistIntent::Stop));
        assert_eq!(keys.pause_resume, Ok(PlaylistIntent::Pause));
        assert_eq!(keys.previous, Err(Msg::PlaylistReasonNoPrevious.en()));
        assert_eq!(keys.next, Ok(PlaylistIntent::Next));
        // Loop All wraps Previous; loop One does not wrap Next.
        let keys = transport_availability(&list(PlaylistLoopMode::All, playing(1, 0)), None);
        assert_eq!(keys.previous, Ok(PlaylistIntent::Previous));
        let keys = transport_availability(&list(PlaylistLoopMode::One, playing(4, 0)), None);
        assert_eq!(keys.next, Err(Msg::PlaylistReasonNoNext.en()));

        let paused = list(
            PlaylistLoopMode::Off,
            PlaylistRunState::Paused {
                entry: 2,
                take: 1,
                cycle: 0,
                elapsed_frames: 1,
            },
        );
        assert_eq!(
            transport_availability(&paused, None).pause_resume,
            Ok(PlaylistIntent::Resume)
        );

        let mut none_enabled = stopped.clone();
        for entry in &mut none_enabled.entries {
            entry.enabled = false;
        }
        assert_eq!(
            transport_availability(&none_enabled, None).start,
            Err(Msg::PlaylistReasonNoEnabled.en())
        );

        // The session gate overrides every key.
        let gate = Msg::ReasonNoTransition.en();
        let keys = transport_availability(&first, Some(gate));
        for key in [
            keys.start,
            keys.stop,
            keys.pause_resume,
            keys.previous,
            keys.next,
        ] {
            assert_eq!(key, Err(gate));
        }

        // Row keys: Jump while on air, Start from a stopped list.
        assert_eq!(
            row_take(&first, 4, None),
            Ok(PlaylistIntent::Jump { entry: 4 })
        );
        assert_eq!(
            row_take(&first, 1, None),
            Err(Msg::PlaylistReasonOnAir.en())
        );
        assert_eq!(
            row_take(&first, 3, None),
            Err(Msg::PlaylistReasonEntryDisabled.en())
        );
        assert_eq!(
            row_take(&stopped, 2, None),
            Ok(PlaylistIntent::Start { from: Some(2) })
        );
        assert_eq!(row_take(&stopped, 2, Some(gate)), Err(gate));
    }

    #[test]
    fn list_edits_send_the_whole_list_and_respect_the_ends() {
        let stopped = list(PlaylistLoopMode::Off, PlaylistRunState::Stopped);
        let ids = |intent: Result<PlaylistIntent, &'static str>| match intent.unwrap() {
            PlaylistIntent::Set { entries, .. } => {
                entries.iter().map(|entry| entry.id).collect::<Vec<_>>()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(
            ids(list_edit(&stopped, ListEdit::MoveUp(2), None)),
            [2, 1, 3, 4]
        );
        assert_eq!(
            ids(list_edit(&stopped, ListEdit::MoveDown(2), None)),
            [1, 3, 2, 4]
        );
        assert_eq!(
            ids(list_edit(&stopped, ListEdit::Remove(3), None)),
            [1, 2, 4]
        );
        assert_eq!(
            list_edit(&stopped, ListEdit::MoveUp(1), None),
            Err(Msg::PlaylistReasonFirst.en())
        );
        assert_eq!(
            list_edit(&stopped, ListEdit::MoveDown(4), None),
            Err(Msg::PlaylistReasonLast.en())
        );
        let Ok(PlaylistIntent::Set { entries, loop_mode }) =
            list_edit(&stopped, ListEdit::ToggleEnabled(3), None)
        else {
            panic!("toggle")
        };
        assert!(entries[2].enabled);
        assert_eq!(loop_mode, PlaylistLoopMode::Off);
        assert!(matches!(
            list_edit(&stopped, ListEdit::Loop(PlaylistLoopMode::All), None),
            Ok(PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::All,
                ..
            })
        ));
        assert!(list_edit(&stopped, ListEdit::Loop(PlaylistLoopMode::Off), None).is_err());
        let gate = Msg::PlaylistReasonRunning.en();
        assert_eq!(
            list_edit(&stopped, ListEdit::Remove(1), Some(gate)),
            Err(gate)
        );

        // The form appends with a fresh id and updates in place.
        let mut form = EntryForm::new(rate());
        assert_eq!(form.duration, "00:00:10:00");
        assert_eq!(
            form.add_intent(&stopped, rate(), None),
            Err(Msg::PlaylistReasonNoInput.en())
        );
        form.input = Some(input(2));
        form.transition = PlaylistTransitionKind::Wipe;
        let Ok(PlaylistIntent::Set { entries, .. }) = form.add_intent(&stopped, rate(), None)
        else {
            panic!("add")
        };
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[4].id, 5);
        assert_eq!(entries[4].duration_frames, 250);
        assert_eq!(entries[4].transition_frames, 13);
        form.duration = "bad".into();
        assert_eq!(
            form.add_intent(&stopped, rate(), None),
            Err(Msg::PlaylistReasonInvalid.en())
        );

        let mut form = EntryForm::load(&stopped.entries[1], rate());
        assert_eq!(form.duration, "00:00:05:00");
        assert_eq!(
            form.update_intent(&stopped, rate(), None),
            Err(Msg::PlaylistReasonNoChange.en())
        );
        form.duration = "8".into();
        let Ok(PlaylistIntent::Set { entries, .. }) = form.update_intent(&stopped, rate(), None)
        else {
            panic!("update")
        };
        assert_eq!(entries[1].id, 2);
        assert_eq!(entries[1].duration_frames, 200);
        assert_eq!(entries.len(), 4);

        let full = PlaylistStatus {
            entries: (1..=u64::try_from(MAX_PLAYLIST_ENTRIES).unwrap())
                .map(|id| entry(id, 1, 25, true))
                .collect(),
            ..stopped
        };
        form.editing = None;
        form.duration = "1".into();
        assert_eq!(
            form.add_intent(&full, rate(), None),
            Err(Msg::PlaylistReasonFull.en())
        );
        assert_eq!(new_entry_id(&[]), 1);
        assert_eq!(
            new_entry_id(&[entry(u64::MAX, 1, 1, true), entry(1, 1, 1, true)]),
            2
        );
    }

    #[test]
    fn labels_word_phases_and_transitions_in_both_languages() {
        let fade = entry(2, 2, 125, true);
        assert_eq!(entry_transition_text(Locale::ENGLISH, &fade), "Fade 12 fr");
        assert_eq!(
            entry_transition_text(Locale::ENGLISH, &entry(1, 1, 1, true)),
            "Cut"
        );
        assert_ne!(entry_transition_text(ES, &fade), "Fade 12 fr");
        let mut stinger = entry(3, 3, 125, true);
        stinger.transition = PlaylistTransitionKind::Stinger;
        stinger.stinger_slot = Some(2);
        stinger.transition_frames = 5;
        assert_eq!(
            entry_transition_text(Locale::ENGLISH, &stinger),
            "Stinger S2 5 fr"
        );
        assert_eq!(transition_label(PlaylistTransitionKind::Fade), "Fade");
        assert_eq!(
            entry_transition_text(
                Locale::ENGLISH,
                &PlaylistEntrySpec {
                    transition: PlaylistTransitionKind::Fade,
                    transition_frames: 5,
                    stinger_slot: None,
                    ..entry(2, 2, 125, true)
                }
            ),
            "Fade 5 fr"
        );
    }

    #[test]
    fn countdowns_carry_a_leading_minus_and_durations_do_not() {
        assert_eq!(countdown_timecode(37 * 25 + 24, rate()), "-00:00:37:24");
        assert_eq!(countdown_timecode(0, rate()), "-00:00:00:00");
        assert_eq!(
            countdown_timecode(250, rate()),
            format!("-{}", timecode(250, rate()))
        );
        assert!(!timecode(250, rate()).starts_with('-'));
    }

    #[test]
    fn playlist_panel_state_anchors_countdown_and_selection() {
        let stopped = list(PlaylistLoopMode::Off, PlaylistRunState::Stopped);
        let start = Instant::now();
        let mut panel = PlaylistPanelState::default();
        panel.sync(Some(&stopped), start);
        assert_eq!(panel.now_frame(rate(), start), Some(100));
        assert_eq!(
            panel.now_frame(rate(), start + Duration::from_millis(400)),
            Some(110)
        );

        panel.select(&stopped.entries[1], rate());
        assert_eq!(panel.selected, Some(2));
        assert!(panel.focus_form);
        assert_eq!(panel.form.as_ref().and_then(|form| form.editing), Some(2));

        let mut changed = stopped.clone();
        changed.frame = 200;
        let later = start + Duration::from_secs(1);
        panel.sync(Some(&changed), later);
        assert_eq!(panel.now_frame(rate(), later), Some(200));

        let mut removed = changed;
        removed.entries.retain(|entry| entry.id != 2);
        panel.sync(Some(&removed), later);
        assert_eq!(panel.selected, None);
        assert_eq!(panel.form.as_ref().and_then(|form| form.editing), None);

        panel.sync(None, later);
        assert_eq!(panel.now_frame(rate(), later), None);
    }
}
