//! Monitor well captions, routing and geometry helpers.
//!
//! Routing labels, fallback input names, monitor heights, caption state
//! (encoded/simulated live, stale and absent frames) and frame freshness live
//! here so any shell words and lays out monitor wells identically.

use std::time::{Duration, Instant};

use fm_protocol::{MonitorFrameOrigin, MonitorImage, MonitorTap, WireInputId};
use fm_types::InputId;

use crate::i18n::{Arg, Locale, Msg};
use crate::monitor_frames::FrameState;
use crate::{BusSelection, ClientView, SwitcherState};

/// Routing labels for the two monitor wells.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonitorRouting {
    pub desired: (InputId, String),
    pub realized: (InputId, String),
}

/// Projects the switcher bus selection into input ids and names.
#[must_use]
pub fn monitor_routing(
    l: Locale,
    switcher: SwitcherState,
    inputs: &[InputId],
    input_names: &[String],
    select: fn(BusSelection) -> InputId,
) -> MonitorRouting {
    let desired = select(switcher.desired);
    let realized = select(switcher.realized);
    MonitorRouting {
        desired: (desired, input_name(l, inputs, input_names, desired)),
        realized: (realized, input_name(l, inputs, input_names, realized)),
    }
}

/// The label of an input from a replicated view.
#[must_use]
pub fn label_for_input(l: Locale, view: &ClientView, input: InputId) -> String {
    input_name(l, &view.inputs, &view.input_names, input)
}

/// `Input {id}` in the console language, for an input the view does not
/// name.
#[must_use]
pub fn fallback_input_name(l: Locale, input: InputId) -> String {
    l.format(
        Msg::InputFallbackName,
        &[("input", Arg::Str(&input.to_string()))],
    )
}

/// The label of `input` from the input list and parallel names, falling
/// back to [`fallback_input_name`].
#[must_use]
pub fn input_name(l: Locale, inputs: &[InputId], input_names: &[String], input: InputId) -> String {
    inputs
        .iter()
        .position(|candidate| *candidate == input)
        .and_then(|index| input_names.get(index).cloned())
        .unwrap_or_else(|| fallback_input_name(l, input))
}

/// Which bus a monitor well shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bus {
    Preview,
    Program,
}

impl Bus {
    /// The monitor tap feeding this well.
    #[must_use]
    pub const fn tap(self) -> MonitorTap {
        match self {
            Self::Preview => MonitorTap::Preview,
            Self::Program => MonitorTap::Program,
        }
    }

    /// The well's header label in the console language.
    #[must_use]
    pub fn label(self, l: Locale) -> &'static str {
        l.text(match self {
            Self::Preview => Msg::TallyPreview,
            Self::Program => Msg::TallyProgram,
        })
    }

    /// The bus named inside a sentence (`preview`, `program`).
    #[must_use]
    pub fn lowercase_label(self, l: Locale) -> &'static str {
        l.text(match self {
            Self::Preview => Msg::BusPreviewLower,
            Self::Program => Msg::BusProgramLower,
        })
    }

    /// Routing labels for this bus.
    #[must_use]
    pub fn routing(self, l: Locale, view: &ClientView) -> MonitorRouting {
        monitor_routing(
            l,
            view.switcher,
            &view.inputs,
            &view.input_names,
            match self {
                Self::Preview => |selection: BusSelection| selection.preview,
                Self::Program => |selection: BusSelection| selection.program,
            },
        )
    }
}

/// Facts about one delivered monitor frame that drive its caption.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameFacts {
    pub origin: MonitorFrameOrigin,
    pub input: WireInputId,
    pub width: u16,
    pub height: u16,
    /// Time since the client finished assembling the frame.
    pub age: Duration,
}

impl FrameFacts {
    /// Facts for an image received at `received_at`, observed at `now`.
    #[must_use]
    pub fn of(image: &MonitorImage, received_at: Instant, now: Instant) -> Self {
        Self {
            origin: image.origin,
            input: image.input,
            width: image.width,
            height: image.height,
            age: now.saturating_duration_since(received_at),
        }
    }
}

/// How a well paints its delivered frame, if any.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PictureMode {
    /// No frame: routing placeholder only.
    Hidden,
    /// A current frame, painted at full brightness.
    Live,
    /// A frame that is too old or no longer matches routing, painted dimmed.
    Stale,
}

/// Operator-facing caption, badges, and tooltip note for one well.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonitorCaption {
    pub picture: PictureMode,
    /// Badge words as catalog English; worded in the console language when
    /// painted.
    pub badges: Vec<&'static str>,
    pub text: String,
    pub note: String,
}

/// Canvas shape assumed until the first monitor frame arrives.
pub const DEFAULT_CANVAS: (u16, u16) = (16, 9);

/// Height of the tally-colored header strip above each monitor.
pub const MONITOR_HEADER_HEIGHT: f32 = 26.0;

/// Height of the audio level strip under a monitor in a tile taller than
/// the picture needs.
pub const MONITOR_METER_HEIGHT: f32 = 34.0;

/// Height of a monitor well `width` points wide for a `canvas` shape.
///
/// A 16:9 canvas fills the width exactly. Taller canvases (4:3, square,
/// portrait) may grow beyond the 16:9 height up to `height_budget`, so a
/// portrait program is pillarboxed in a tall well instead of shrunk into a
/// 16:9 box; wider canvases get a shorter well.
#[must_use]
pub fn monitor_video_height(width: f32, canvas: (u16, u16), height_budget: f32) -> f32 {
    let (canvas_width, canvas_height) = if canvas.0 == 0 || canvas.1 == 0 {
        DEFAULT_CANVAS
    } else {
        canvas
    };
    let natural = width * f32::from(canvas_height) / f32::from(canvas_width);
    let widescreen = width * 9.0 / 16.0;
    natural.min(widescreen.max(height_budget)).max(1.0).round()
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Whether a delivered frame may be shown as current: it must be fresh, and
/// a simulated frame must show the currently realized source. Native frames
/// are read back from the compositor's own output, so they carry the
/// realized source by construction.
#[must_use]
pub fn picture_visible(
    origin: MonitorFrameOrigin,
    frame_input: WireInputId,
    realized_input: Option<WireInputId>,
    age: Duration,
) -> bool {
    FrameState::from_picture(origin, frame_input, realized_input, duration_ms(age)).is_live()
}

/// Caption semantics for one well. `native_runtime` is true when the server
/// is known to deliver native frames (any tap carries a native frame).
#[must_use]
pub fn monitor_caption(
    l: Locale,
    bus: Bus,
    frame: Option<FrameFacts>,
    realized_input: Option<WireInputId>,
    native_runtime: bool,
) -> MonitorCaption {
    let state = frame.map(|frame| {
        FrameState::from_picture(
            frame.origin,
            frame.input,
            realized_input,
            duration_ms(frame.age),
        )
    });
    monitor_caption_for_state(l, bus, frame, state, native_runtime)
}

/// Caption semantics for one well with a precomputed frame state.
#[must_use]
pub fn monitor_caption_for_state(
    l: Locale,
    bus: Bus,
    frame: Option<FrameFacts>,
    state: Option<FrameState>,
    native_runtime: bool,
) -> MonitorCaption {
    let Some(frame) = frame else {
        return if bus == Bus::Preview && native_runtime {
            MonitorCaption {
                picture: PictureMode::Hidden,
                badges: Vec::new(),
                text: l.text(Msg::MonitorNoPreviewTap).to_owned(),
                note: l.text(Msg::MonitorNoPreviewTapNote).to_owned(),
            }
        } else {
            MonitorCaption {
                picture: PictureMode::Hidden,
                badges: Vec::new(),
                text: l.text(Msg::MonitorNoFeed).to_owned(),
                note: l.format(
                    Msg::MonitorNoFeedNote,
                    &[("bus", Arg::Str(bus.lowercase_label(l)))],
                ),
            }
        };
    };
    let simulated = frame.origin == MonitorFrameOrigin::Simulated;
    let (width, height) = (frame.width, frame.height);
    let size = [
        ("width", Arg::Plain(u64::from(width))),
        ("height", Arg::Plain(u64::from(height))),
    ];
    if state.is_some_and(FrameState::is_live) {
        return if simulated {
            MonitorCaption {
                picture: PictureMode::Live,
                badges: vec![Msg::BadgeSimulated.en()],
                text: l.format(Msg::MonitorSimulated, &size),
                note: l.text(Msg::MonitorSimulatedNote).to_owned(),
            }
        } else {
            MonitorCaption {
                picture: PictureMode::Live,
                badges: Vec::new(),
                text: l.format(Msg::MonitorEncoded, &size),
                note: l.format(Msg::MonitorEncodedNote, &size),
            }
        };
    }
    let text = if FrameState::age_is_stale(duration_ms(frame.age)) {
        #[allow(clippy::cast_possible_truncation)] // ages are far below u64::MAX ms
        let age = l.seconds_tenths(frame.age.as_millis() as u64);
        l.format(Msg::MonitorStaleAge, &[("age", Arg::Str(&age))])
    } else {
        l.text(Msg::MonitorStaleMismatch).to_owned()
    };
    MonitorCaption {
        picture: PictureMode::Stale,
        badges: if simulated {
            vec![Msg::BadgeSimulated.en(), Msg::BadgeStale.en()]
        } else {
            vec![Msg::BadgeStale.en()]
        },
        text,
        note: l.text(Msg::MonitorStaleNote).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use super::*;
    use crate::i18n::Language;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn wire(value: u128) -> WireInputId {
        WireInputId::from_domain(input(value))
    }

    fn facts(origin: MonitorFrameOrigin, input: u128, age_ms: u64) -> FrameFacts {
        FrameFacts {
            origin,
            input: wire(input),
            width: 640,
            height: 360,
            age: Duration::from_millis(age_ms),
        }
    }

    #[test]
    fn input_names_and_monitor_height_follow_the_view() {
        let inputs = [input(1), input(3)];
        let names = ["Graphics".to_owned()];
        assert_eq!(
            input_name(Locale::ENGLISH, &inputs, &names, input(1)),
            "Graphics"
        );
        assert_eq!(
            input_name(Locale::ENGLISH, &inputs, &names, input(3)),
            "Input 3"
        );
        assert_eq!(fallback_input_name(Locale::ENGLISH, input(3)), "Input 3");
        assert!((monitor_video_height(640.0, (16, 9), 900.0) - 360.0).abs() < f32::EPSILON);
        assert!((monitor_video_height(640.0, (1920, 1080), 100.0) - 360.0).abs() < f32::EPSILON);
        assert!((monitor_video_height(640.0, (1080, 1920), 540.0) - 540.0).abs() < f32::EPSILON);
        assert!((monitor_video_height(640.0, (1080, 1920), 100.0) - 360.0).abs() < f32::EPSILON);
        assert!((monitor_video_height(640.0, (1, 1), 5_000.0) - 640.0).abs() < f32::EPSILON);
        assert!((monitor_video_height(640.0, (0, 0), 900.0) - 360.0).abs() < f32::EPSILON);
    }

    #[test]
    fn picture_visibility_follows_age_and_realized_source() {
        let age = Duration::from_millis(100);
        let stale = Duration::from_millis(crate::monitor_frames::MONITOR_STALE_AFTER_MS);
        assert!(picture_visible(
            MonitorFrameOrigin::Simulated,
            wire(1),
            Some(wire(1)),
            age
        ));
        assert!(!picture_visible(
            MonitorFrameOrigin::Simulated,
            wire(1),
            Some(wire(2)),
            age
        ));
        assert!(!picture_visible(
            MonitorFrameOrigin::Simulated,
            wire(1),
            Some(wire(1)),
            stale
        ));
        assert!(picture_visible(
            MonitorFrameOrigin::Native,
            wire(9),
            Some(wire(2)),
            age
        ));
    }

    #[test]
    fn monitor_captions_state_origin_size_staleness_and_absence() {
        let caption_of = |bus, frame, native_runtime| {
            monitor_caption(Locale::ENGLISH, bus, frame, Some(wire(1)), native_runtime)
        };
        let sim = MonitorFrameOrigin::Simulated;
        let native = MonitorFrameOrigin::Native;
        #[allow(clippy::type_complexity)]
        let cases: [(Bus, Option<FrameFacts>, bool, PictureMode, &[&str], &str); 9] = [
            (
                Bus::Program,
                Some(facts(sim, 1, 100)),
                false,
                PictureMode::Live,
                &["SIMULATED"],
                "SIMULATED RENDER · 640×360 encoded preview",
            ),
            (
                Bus::Preview,
                Some(facts(sim, 1, 100)),
                false,
                PictureMode::Live,
                &["SIMULATED"],
                "SIMULATED RENDER · 640×360 encoded preview",
            ),
            (
                Bus::Program,
                Some(facts(native, 9, 100)),
                true,
                PictureMode::Live,
                &[],
                "ENCODED PREVIEW 640×360 · CPU readback",
            ),
            (
                Bus::Program,
                Some(facts(sim, 1, 2_500)),
                false,
                PictureMode::Stale,
                &["SIMULATED", "STALE"],
                "STALE · last encoded frame 2.5 s old",
            ),
            (
                Bus::Program,
                Some(facts(native, 1, 1_000)),
                true,
                PictureMode::Stale,
                &["STALE"],
                "STALE · last encoded frame 1.0 s old",
            ),
            (
                Bus::Preview,
                Some(facts(sim, 2, 100)),
                false,
                PictureMode::Stale,
                &["SIMULATED", "STALE"],
                "STALE · encoded frame does not match the realized source",
            ),
            (
                Bus::Program,
                None,
                false,
                PictureMode::Hidden,
                &[],
                "NO VIDEO FEED · waiting for encoded preview",
            ),
            (
                Bus::Program,
                None,
                true,
                PictureMode::Hidden,
                &[],
                "NO VIDEO FEED · waiting for encoded preview",
            ),
            (
                Bus::Preview,
                None,
                true,
                PictureMode::Hidden,
                &[],
                "NO PREVIEW TAP · waiting for the native Preview frame",
            ),
        ];
        for (bus, frame, native_runtime, picture, badges, text) in cases {
            let caption = caption_of(bus, frame, native_runtime);
            assert_eq!(caption.picture, picture, "{bus:?} {frame:?}");
            assert_eq!(caption.badges, badges, "{bus:?} {frame:?}");
            assert_eq!(caption.text, text, "{bus:?} {frame:?}");
            assert_ne!(caption.note, "");
        }
        let note = caption_of(Bus::Program, Some(facts(sim, 1, 0)), false).note;
        for part in ["scene layers", "overlays", "Fade to Black is not"] {
            assert!(note.contains(part), "{note}");
        }
        let spanish = Locale::new(Language::Spanish);
        let note = monitor_caption(spanish, Bus::Program, None, None, false).note;
        assert!(!note.is_empty());
    }
}
