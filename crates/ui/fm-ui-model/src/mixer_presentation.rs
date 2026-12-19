//! Toolkit-free mixer fader, meter, loudness and group presentation.
//!
//! The mixer's fader taper, meter scale, gain/balance formatting and
//! validation, loudness readouts, VCA group membership and operator labels
//! live here so every shell computes identical values. Drawing, theme colors
//! and state adapters stay in the egui shell.

use fm_protocol::{
    AudioLoudnessMeter, AudioMeterChannel, AudioMetersMessage, AudioOutputDevice,
    AudioOutputInventory,
};
use fm_types::strip_dsp::StripDspTarget;

use crate::i18n::{Arg, Locale, Msg};
use crate::mixer::{MAX_GAIN_MILLIDB, MIN_GAIN_MILLIDB};
use crate::{ClientView, InputAudioStripStatus, Refusal, StudioConnectionStatus};

/// Longest strip label or group name, in UTF-8 bytes.
pub const MAX_LABEL_BYTES: usize = fm_protocol::MAX_AUDIO_LABEL_BYTES;
/// Lowest level shown on the meter scale.
pub const METER_FLOOR_DB: f32 = -60.0;
/// Meter zone boundaries: green below, amber between, red above.
pub const METER_YELLOW_DB: f32 = -18.0;
pub const METER_RED_DB: f32 = -6.0;
/// Segment count bounds; the count follows the meter height so each
/// segment stays about [`METER_SEGMENT_PITCH`] tall.
pub const METER_MIN_SEGMENTS: usize = 24;
pub const METER_MAX_SEGMENTS: usize = 120;
pub const METER_SEGMENT_PITCH: f32 = 4.0;
/// Meter scale marks in dBFS.
pub const METER_TICKS_DB: [f32; 8] = [0.0, -6.0, -12.0, -18.0, -24.0, -36.0, -48.0, -60.0];
/// The finer meter scale of a tall meter: every 3 dB near full scale.
pub const FINE_METER_TICKS_DB: [f32; 13] = [
    0.0, -3.0, -6.0, -9.0, -12.0, -15.0, -18.0, -21.0, -24.0, -30.0, -36.0, -48.0, -60.0,
];
/// The meter scale: (dBFS, travel 0..=1) breakpoints, piecewise linear in
/// dB between them. Like a broadcast programme meter the scale expands
/// toward full scale, so the working range from -24 to 0 dBFS takes most of
/// the height and the noise floor is compressed.
pub const METER_SCALE: [(f32, f32); 8] = [
    (-60.0, 0.0),
    (-48.0, 0.08),
    (-36.0, 0.18),
    (-24.0, 0.32),
    (-18.0, 0.44),
    (-12.0, 0.59),
    (-6.0, 0.78),
    (0.0, 1.0),
];
/// Width of the tick-mark gutter on the right of a meter well.
pub const METER_TICK_GUTTER: f32 = 4.0;
/// Fader travel breakpoints: (travel 0..=1, gain in milli-dB). Piecewise
/// linear in dB between them, so the useful range around unity gets most of
/// the travel, as on a console fader.
pub const FADER_TAPER: [(f32, i32); 8] = [
    (0.0, MIN_GAIN_MILLIDB),
    (0.08, -60_000),
    (0.22, -40_000),
    (0.42, -20_000),
    (0.57, -10_000),
    (0.72, 0),
    (0.86, 10_000),
    (1.0, MAX_GAIN_MILLIDB),
];
/// Fader scale marks: (gain in milli-dB, label).
pub const FADER_TICKS: [(i32, &str); 7] = [
    (10_000, "+10"),
    (0, "0"),
    (-10_000, "10"),
    (-20_000, "20"),
    (-40_000, "40"),
    (-60_000, "60"),
    (MIN_GAIN_MILLIDB, "∞"),
];
/// The finer fader scale of a tall fader.
pub const FINE_FADER_TICKS: [(i32, &str); 13] = [
    (20_000, "+20"),
    (10_000, "+10"),
    (5_000, "+5"),
    (0, "0"),
    (-5_000, "5"),
    (-10_000, "10"),
    (-15_000, "15"),
    (-20_000, "20"),
    (-30_000, "30"),
    (-40_000, "40"),
    (-50_000, "50"),
    (-60_000, "60"),
    (MIN_GAIN_MILLIDB, "∞"),
];
/// Gain step of the fader and its keyboard nudges, in milli-dB.
pub const FADER_STEP_MDB: i32 = 100;
pub const FADER_KEY_STEP_MDB: i32 = 500;
/// Least vertical distance between two Master scale labels.
pub const METER_LABEL_SPACING: f32 = 10.0;

/// Width of the narrowest (compact) channel strip.
pub const STRIP_WIDTH: f32 = 82.0;
/// Width of the widest channel strip: wider strips would only add empty
/// space between the meter and the fader.
pub const MAX_STRIP_WIDTH: f32 = 150.0;
/// Horizontal inner margins of a strip frame.
pub const STRIP_FRAME_WIDTH: f32 = 10.0;
/// Horizontal gap between adjacent strips.
pub const STRIP_GAP: f32 = 6.0;
/// Narrowest meter and fader height.
pub const MIN_FADER_HEIGHT: f32 = 120.0;
/// Tallest meter and fader height.
pub const MAX_FADER_HEIGHT: f32 = 1_000.0;
/// From this meter and fader height up, the scales carry the fine marks.
pub const FINE_SCALE_HEIGHT: f32 = 360.0;
/// Room kept free beside the strips for the rule before the pinned
/// Monitor and Master strips and for rounding.
pub const MIXER_SIDE_RESERVE: f32 = 8.0;
/// Room kept free under the strips, so a panel that fits them never
/// scrolls.
pub const MIXER_BOTTOM_RESERVE: f32 = 16.0;
/// Vertical space a strip needs besides its fader and meters.
pub const STRIP_CHROME_HEIGHT: f32 = 322.0;
/// Height of the label, group, gain, balance, and delay entry rows inside
/// the chrome.
pub const ENTRY_ROWS_HEIGHT: f32 = 124.0;
/// The fader cap of a compact strip; wider strips get a larger cap.
const FADER_CAP: (f32, f32) = (26.0, 14.0);

/// Total width the mixer wants for `strips` input strips plus Master.
#[must_use]
#[allow(clippy::cast_precision_loss)] // strip counts are tiny
pub fn mixer_width(strips: usize) -> f32 {
    (strips as f32 + 1.0) * strip_pitch(STRIP_WIDTH) + 34.0
}

/// Distance from one strip's left edge to the next one's, for strips
/// `width` wide (the frame's stroke adds 2 points).
const fn strip_pitch(width: f32) -> f32 {
    width + 2.0 + STRIP_GAP
}

/// The size of every strip in a mixer panel: the strips share the panel's
/// width (wider up to [`MAX_STRIP_WIDTH`], never narrower than the compact
/// [`STRIP_WIDTH`]) and their meters and faders take its height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StripLayout {
    /// Outer width of each input, group, Monitor, and Master strip.
    pub width: f32,
    /// Height of each strip's meter and fader.
    pub fader_height: f32,
}

impl StripLayout {
    /// Content width inside a strip frame.
    #[must_use]
    pub const fn inner_width(self) -> f32 {
        self.width - STRIP_FRAME_WIDTH
    }

    /// Distance from one strip's left edge to the next one's.
    #[must_use]
    pub const fn pitch(self) -> f32 {
        strip_pitch(self.width)
    }

    /// How far the strip has grown from compact (0) to the widest (1).
    fn growth(self) -> f32 {
        ((self.width - STRIP_WIDTH) / (MAX_STRIP_WIDTH - STRIP_WIDTH)).clamp(0.0, 1.0)
    }

    /// Width of one meter bar: 5 points on a compact strip, up to 10 on
    /// the widest.
    #[must_use]
    pub fn bar_width(self) -> f32 {
        5.0f32.mul_add(self.growth(), 5.0).round()
    }

    /// The fader cap: 26x14 on a compact strip, up to 40x18 on the widest.
    #[must_use]
    pub fn fader_cap(self) -> (f32, f32) {
        let growth = self.growth();
        (
            14.0f32.mul_add(growth, FADER_CAP.0).round(),
            4.0f32.mul_add(growth, FADER_CAP.1).round(),
        )
    }

    /// Whether the meter and fader are tall enough for the fine scales.
    #[must_use]
    pub fn fine_scale(self) -> bool {
        self.fader_height >= FINE_SCALE_HEIGHT
    }

    /// The meter's scale marks.
    #[must_use]
    pub fn meter_ticks(self) -> &'static [f32] {
        if self.fine_scale() {
            &FINE_METER_TICKS_DB
        } else {
            &METER_TICKS_DB
        }
    }

    /// The fader's scale marks.
    #[must_use]
    pub fn fader_ticks(self) -> &'static [(i32, &'static str)] {
        if self.fine_scale() {
            &FINE_FADER_TICKS
        } else {
            &FADER_TICKS
        }
    }
}

/// Lays out `strips` input and group strips plus the pinned Monitor and
/// Master strips in a mixer panel `panel_width` wide and `panel_height`
/// tall (the mixer's whole area, header included). `details`: the typed
/// entries show and take height from the faders.
#[must_use]
#[allow(clippy::cast_precision_loss)] // strip counts are tiny
pub fn strip_layout(
    panel_width: f32,
    panel_height: f32,
    strips: usize,
    details: bool,
) -> StripLayout {
    let chrome = if details {
        STRIP_CHROME_HEIGHT
    } else {
        STRIP_CHROME_HEIGHT - ENTRY_ROWS_HEIGHT
    };
    let fader_height = (panel_height - chrome - MIXER_BOTTOM_RESERVE)
        .clamp(MIN_FADER_HEIGHT, MAX_FADER_HEIGHT)
        .floor();
    // `n` strips at pitch `p` take `n * p - gap`; with the two pinned
    // strips beside the rule that is `(strips + 2) * p`.
    let count = strips as f32 + 2.0;
    let pitch = (panel_width - MIXER_SIDE_RESERVE) / count;
    let width = (pitch - 2.0 - STRIP_GAP)
        .floor()
        .clamp(STRIP_WIDTH, MAX_STRIP_WIDTH);
    StripLayout {
        width,
        fader_height,
    }
}

/// Width of the scrolling strip area inside `room` for `strips` strips at
/// `pitch`: all the room when every strip fits, else only as many whole
/// strips as fit, so the pinned Monitor and Master strips never sit beside
/// a sliver.
#[must_use]
#[allow(clippy::cast_precision_loss)] // strip counts are tiny
pub fn whole_strips_width(room: f32, strips: usize, pitch: f32) -> f32 {
    let content = strips as f32 * pitch - STRIP_GAP;
    if content <= room {
        return room;
    }
    let whole = ((room + STRIP_GAP) / pitch).floor().max(1.0);
    (whole * pitch - STRIP_GAP).min(room)
}

/// The groups that have member strips, directly or through a nested
/// group, ascending, with those members.
#[must_use]
pub fn active_groups(view: &ClientView) -> Vec<(u8, Vec<fm_types::InputId>)> {
    group_members(&view.audio_mixer, &view.input_audio_strips)
}

/// [`active_groups`] over a mixer status and its strips.
#[must_use]
pub fn group_members(
    mixer: &fm_protocol::AudioMixerStatus,
    strips: &[InputAudioStripStatus],
) -> Vec<(u8, Vec<fm_types::InputId>)> {
    (1..=4_u8)
        .filter_map(|group| {
            let members = strips
                .iter()
                .filter(|strip| mixer.chain(strip.group).any(|member| member == group))
                .map(|strip| strip.input)
                .collect::<Vec<_>>();
            (!members.is_empty()).then_some((group, members))
        })
        .collect()
}

/// The parents `group` may take without a cycle, ascending.
#[must_use]
pub fn parent_choices(mixer: &fm_protocol::AudioMixerStatus, group: u8) -> Vec<u8> {
    (1..=4_u8)
        .filter(|&parent| parent != group && mixer.parent_is_acyclic(group, Some(parent)))
        .collect()
}

/// The display name of `group` in `view`.
#[must_use]
pub fn group_name(view: &ClientView, group: u8) -> &str {
    view.audio_mixer
        .groups
        .get(usize::from(group).saturating_sub(1))
        .map_or("", |status| status.name.as_str())
}

/// The longest prefix of `text` within [`MAX_LABEL_BYTES`] bytes, cut at a
/// character boundary.
#[must_use]
pub fn bounded_label(text: &str) -> &str {
    let mut end = text.len().min(MAX_LABEL_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Maps a gain in milli-dB onto the fader's 0..=1 travel.
#[must_use]
pub fn fader_position(mdb: i32) -> f32 {
    let (first, last) = (FADER_TAPER[0], FADER_TAPER[FADER_TAPER.len() - 1]);
    if mdb <= first.1 {
        return first.0;
    }
    if mdb >= last.1 {
        return last.0;
    }
    FADER_TAPER
        .windows(2)
        .find(|pair| mdb <= pair[1].1)
        .map_or(last.0, |pair| {
            let ((p0, g0), (p1, g1)) = (pair[0], pair[1]);
            #[allow(clippy::cast_precision_loss)] // milli-dB spans fit f32 exactly
            let t = (mdb - g0) as f32 / (g1 - g0) as f32;
            p0 + t * (p1 - p0)
        })
}

/// Maps a fader travel position back to a gain, snapped to the 0.1 dB step.
#[must_use]
pub fn fader_mdb(position: f32) -> i32 {
    let position = if position.is_nan() {
        0.0
    } else {
        position.clamp(0.0, 1.0)
    };
    let pair = FADER_TAPER
        .windows(2)
        .find(|pair| position <= pair[1].0)
        .unwrap_or(&FADER_TAPER[FADER_TAPER.len() - 2..]);
    let ((p0, g0), (p1, g1)) = (pair[0], pair[1]);
    let t = f64::from((position - p0) / (p1 - p0));
    let mdb = f64::from(g0) + t * f64::from(g1 - g0);
    #[allow(clippy::cast_possible_truncation)] // bounded range
    let snapped = ((mdb / f64::from(FADER_STEP_MDB)).round() as i32) * FADER_STEP_MDB;
    snapped.clamp(FADER_TAPER[0].1, FADER_TAPER[FADER_TAPER.len() - 1].1)
}

/// Formats a fader gain for its dB entry and tooltip: `+0.0 dB`, `-inf dB`
/// at the bottom of the travel.
#[must_use]
pub fn format_gain(l: Locale, mdb: i32) -> String {
    l.decibels(
        f64::from(mdb) / 1000.0,
        f64::from(FADER_TAPER[0].1) / 1000.0,
    )
}

/// Parses a typed gain in dB (`-6.5`, `+3 dB`, `-inf`) to milli-dB. Text that
/// is not a number is refused: `NaN` would otherwise reach the entry as 0 dB.
#[must_use]
pub fn parse_gain(l: Locale, text: &str) -> Option<f64> {
    l.parse_decimal(text.trim().trim_end_matches("dB").trim_end_matches("db"))
        .map(|db| db * 1000.0)
}

/// Converts a linear meter value in millionths of full scale to dBFS.
#[must_use]
pub fn meter_db(millionths: u32) -> f32 {
    if millionths == 0 {
        return f32::NEG_INFINITY;
    }
    #[allow(clippy::cast_possible_truncation)] // dB values are small
    let db = (20.0 * (f64::from(millionths) / 1_000_000.0).log10()) as f32;
    db
}

/// Maps a dBFS level onto the meter's 0..=1 travel along [`METER_SCALE`].
#[must_use]
pub fn meter_fraction(db: f32) -> f32 {
    if db.is_nan() || db <= METER_FLOOR_DB {
        return 0.0;
    }
    METER_SCALE
        .windows(2)
        .find(|pair| db <= pair[1].0)
        .map_or(1.0, |pair| {
            let ((d0, f0), (d1, f1)) = (pair[0], pair[1]);
            f0 + (db - d0) / (d1 - d0) * (f1 - f0)
        })
}

/// The dBFS level at a 0..=1 meter travel; the inverse of
/// [`meter_fraction`] on the scale.
#[must_use]
pub fn meter_db_at(fraction: f32) -> f32 {
    let fraction = if fraction.is_nan() {
        0.0
    } else {
        fraction.clamp(0.0, 1.0)
    };
    METER_SCALE
        .windows(2)
        .find(|pair| fraction <= pair[1].1)
        .map_or(0.0, |pair| {
            let ((d0, f0), (d1, f1)) = (pair[0], pair[1]);
            d0 + (fraction - f0) / (f1 - f0) * (d1 - d0)
        })
}

/// How many segments a meter of `height` points shows.
#[must_use]
pub fn meter_segments(height: f32) -> usize {
    if !height.is_finite() || height <= 0.0 {
        return METER_MIN_SEGMENTS;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // positive, bounded
    let count = (height / METER_SEGMENT_PITCH).round() as usize;
    count.clamp(METER_MIN_SEGMENTS, METER_MAX_SEGMENTS)
}

/// How one meter segment is lit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SegmentLight {
    /// Below the RMS level: fully lit.
    Rms,
    /// Between the RMS level and the latest peak: dimly lit.
    Peak,
    /// Above the latest peak: only the zone tint shows.
    Unlit,
}

/// Lights the segment whose lower edge sits at `low` (meter travel), given
/// the RMS and latest-peak travel of its bar.
#[must_use]
pub fn segment_light(low: f32, rms: f32, peak: f32) -> SegmentLight {
    if low < rms {
        SegmentLight::Rms
    } else if low < peak {
        SegmentLight::Peak
    } else {
        SegmentLight::Unlit
    }
}

/// The Master scale's label for a tick: `0`, `-6`, … (ASCII minus, as on
/// hardware meter bridges).
#[must_use]
pub fn meter_tick_label(db: f32) -> String {
    #[allow(clippy::cast_possible_truncation)] // whole-dB ticks
    let whole = db.round() as i32;
    format!("{whole}")
}

/// Formats a stereo balance in basis points as `C`, `L 25`, or `R 25` percent.
#[must_use]
pub fn format_balance(basis_points: f64) -> String {
    #[allow(clippy::cast_possible_truncation)] // the range is bounded to +/-10000
    let percent = (basis_points / 100.0).round() as i64;
    match percent {
        0 => "C".to_owned(),
        value if value < 0 => format!("L{}", -value),
        value => format!("R{value}"),
    }
}

/// Parses `C`, `L25`, `R25`, or a signed percent back to basis points.
#[must_use]
pub fn parse_balance(text: &str) -> Option<f64> {
    let text = text.trim();
    let upper = text.to_ascii_uppercase();
    if upper == "C" {
        return Some(0.0);
    }
    let (sign, digits) = if let Some(rest) = upper.strip_prefix('L') {
        (-1.0, rest)
    } else if let Some(rest) = upper.strip_prefix('R') {
        (1.0, rest)
    } else {
        (1.0, upper.as_str())
    };
    digits
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|percent| !percent.is_nan())
        .map(|percent| sign * percent * 100.0)
}

/// Header badge text for stale meters: `METERS STALE · 2.4 s`.
#[must_use]
pub fn stale_meter_label(l: Locale, age_ms: u32) -> String {
    l.format(
        Msg::MetersStale,
        &[("age", Arg::Str(&l.seconds_tenths(u64::from(age_ms))))],
    )
}

/// Header text for the latched clip lamps, when any are lit.
#[must_use]
pub fn clip_reset_label(l: Locale, clipped: usize) -> Option<String> {
    (clipped > 0).then(|| l.format(Msg::ResetClips, &[("count", Arg::from(clipped))]))
}

/// A milli-LUFS or milli-dBTP value with one decimal, or `--` for none.
#[must_use]
pub fn format_loudness(l: Locale, value: Option<i32>) -> String {
    value.map_or_else(
        || "--".to_owned(),
        |value| l.decimal(f64::from(value) / 1_000.0, 1),
    )
}

/// The loudness hover text: every value of `meter`, or why there is none.
#[must_use]
pub fn loudness_hover(l: Locale, meter: Option<&AudioLoudnessMeter>, master: bool) -> String {
    let Some(meter) = meter else {
        return l.text(Msg::LoudnessIdleHover).to_owned();
    };
    l.format(
        if master {
            Msg::LoudnessMasterHover
        } else {
            Msg::LoudnessStripHover
        },
        &[
            (
                "momentary",
                Arg::Str(&format_loudness(l, meter.momentary_millilufs)),
            ),
            (
                "short",
                Arg::Str(&format_loudness(l, meter.short_term_millilufs)),
            ),
            (
                "integrated",
                Arg::Str(&format_loudness(l, meter.integrated_millilufs)),
            ),
            (
                "peak",
                Arg::Str(&format_loudness(l, meter.true_peak_millidbtp)),
            ),
            (
                "max",
                Arg::Str(&format_loudness(l, meter.max_true_peak_millidbtp)),
            ),
            (
                "range",
                Arg::Str(&format_loudness(l, meter.loudness_range_millilu)),
            ),
        ],
    )
}

/// The meter of a VCA group: per channel, the loudest peak and RMS of its
/// member strips. The daemon meters each input strip after its fader, pan,
/// mute, and group gain, so this is the group's post-fader level without a
/// meter of its own on the wire. `None` while no member has a sample.
#[must_use]
pub fn group_meter(
    inputs: &[fm_protocol::InputAudioMeters],
    members: &[fm_types::InputId],
) -> Option<Vec<AudioMeterChannel>> {
    let mut combined: Option<Vec<AudioMeterChannel>> = None;
    for meter in inputs
        .iter()
        .filter(|meter| members.contains(&meter.input.to_domain()))
    {
        let combined = combined.get_or_insert_with(Vec::new);
        if combined.len() < meter.channels.len() {
            combined.resize(meter.channels.len(), AudioMeterChannel::default());
        }
        for (into, channel) in combined.iter_mut().zip(&meter.channels) {
            into.peak_millionths = into.peak_millionths.max(channel.peak_millionths);
            into.rms_millionths = into.rms_millionths.max(channel.rms_millionths);
        }
    }
    combined
}

/// Width of a meter well for `bars` channel bars `bar` points wide,
/// including its tick gutter.
#[allow(clippy::cast_precision_loss)] // one or two bars
#[must_use]
pub fn meter_width(bars: usize, bar: f32) -> f32 {
    bars as f32 * (bar + 2.0) + 4.0 + METER_TICK_GUTTER
}

/// Formats a dBFS level for meter tooltips.
#[must_use]
pub fn format_db(l: Locale, db: f32) -> String {
    l.decibels(f64::from(db), f64::from(METER_FLOOR_DB))
}

/// The scale ticks that get a label on a meter spanning `top..bottom`, with
/// their y positions: full scale and the floor always, and each other tick
/// only when it keeps `spacing` from the labels around it, so a short
/// compact-window meter drops crowded labels instead of overprinting them.
#[must_use]
pub fn labelled_meter_ticks(ticks: &[f32], top: f32, bottom: f32, spacing: f32) -> Vec<(f32, f32)> {
    let y_of = |db: f32| bottom - meter_fraction(db) * (bottom - top);
    let floor_y = y_of(METER_FLOOR_DB);
    let mut labels: Vec<(f32, f32)> = Vec::new();
    for &db in ticks {
        let y = y_of(db);
        let is_end = db >= 0.0 || db <= METER_FLOOR_DB;
        let clear =
            labels.last().is_none_or(|(_, last)| y - last >= spacing) && floor_y - y >= spacing;
        if is_end || clear {
            labels.push((db, y));
        }
    }
    labels
}

/// The latest BS.1770 loudness `audio_meters` reports for `target`
/// (AU-005).
#[must_use]
pub fn loudness_for(
    audio_meters: Option<&AudioMetersMessage>,
    target: StripDspTarget,
) -> Option<AudioLoudnessMeter> {
    let wire = crate::strip_dsp::wire_target(target);
    audio_meters?
        .loudness
        .iter()
        .find(|meter| meter.target == wire)
        .copied()
}

/// Pure placeholder decision for the mixer header meter notice: ready and
/// synchronized with no audio meter message yet.
#[must_use]
pub const fn meters_unavailable(
    audio_meters: bool,
    connection_status: StudioConnectionStatus,
    has_view: bool,
) -> bool {
    !audio_meters && matches!(connection_status, StudioConnectionStatus::Ready) && has_view
}

/// The operator-facing reason for a failed mixer gate, or the state
/// fallback when the session gate passes.
#[must_use]
pub fn refusal_reason(refusal: Option<Refusal>) -> &'static str {
    refusal.map_or(Msg::ReasonStateDisallows.en(), Refusal::english)
}

/// One listed output device as the picker shows it: its description (or
/// name), then its channel count and whether it is the default.
#[must_use]
pub fn output_device_label(l: Locale, device: &AudioOutputDevice) -> String {
    let mut label = if device.description.is_empty() {
        device.device.clone()
    } else {
        device.description.clone()
    };
    if let Some(channels) = device.channels {
        label.push_str(" · ");
        label.push_str(&l.format(
            Msg::MonitorPickChannels,
            &[("count", Arg::from(u64::from(channels)))],
        ));
    }
    if device.default {
        label.push_str(" · ");
        label.push_str(l.text(Msg::MonitorPickDefault));
    }
    label
}

/// The chosen device when the server's list is known, readable, and does
/// not name it: unplugged, or not an output the server sees.
#[must_use]
pub fn missing_output<'a>(
    current: Option<&'a str>,
    inventory: Option<&AudioOutputInventory>,
) -> Option<&'a str> {
    let inventory = inventory?;
    current.filter(|device| {
        inventory.supported && inventory.error.is_none() && inventory.device(device).is_none()
    })
}

/// The headphone device picker's help: what it does, then whether the list
/// is still awaited or could not be read, and whether the chosen device is
/// no longer listed.
#[must_use]
pub fn output_picker_hover(
    l: Locale,
    inventory: Option<&AudioOutputInventory>,
    missing: Option<&str>,
) -> String {
    let mut hover = l.text(Msg::MonitorPickerHover).to_owned();
    match inventory {
        None => {
            hover.push('\n');
            hover.push_str(l.text(Msg::MonitorPickListingHover));
        }
        Some(AudioOutputInventory {
            error: Some(error), ..
        }) => {
            hover.push('\n');
            hover.push_str(&l.format(
                Msg::MonitorPickListErrorHover,
                &[("error", Arg::Str(error))],
            ));
        }
        Some(_) => {}
    }
    if let Some(device) = missing {
        hover.push('\n');
        hover.push_str(&l.format(
            Msg::MonitorPickMissingHover,
            &[("device", Arg::Str(device))],
        ));
    }
    hover
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_meter_is_the_loudest_member_per_channel() {
        let id = |value: u128| {
            fm_types::InputId::new(core::num::NonZeroU128::new(value).expect("non-zero"))
        };
        let channel = |peak, rms| AudioMeterChannel {
            peak_millionths: peak,
            rms_millionths: rms,
        };
        let meter = |input: u128, channels: Vec<AudioMeterChannel>| fm_protocol::InputAudioMeters {
            input: fm_protocol::WireInputId::from_domain(id(input)),
            channels,
        };
        let inputs = [
            meter(1, vec![channel(500_000, 200_000), channel(100_000, 50_000)]),
            meter(2, vec![channel(300_000, 250_000)]),
            meter(
                3,
                vec![channel(900_000, 900_000), channel(900_000, 900_000)],
            ),
        ];
        assert_eq!(
            group_meter(&inputs, &[id(1), id(2)]),
            Some(vec![channel(500_000, 250_000), channel(100_000, 50_000)])
        );
        assert_eq!(group_meter(&inputs, &[id(4)]), None);
        assert_eq!(group_meter(&[], &[id(1)]), None);
    }

    #[test]
    fn nested_groups_are_active_through_their_children_and_parents_stay_acyclic() {
        let id = |value: u128| {
            fm_types::InputId::new(core::num::NonZeroU128::new(value).expect("non-zero"))
        };
        let mut mixer = fm_protocol::AudioMixerStatus::default();
        mixer.groups[0].parent = Some(2);
        let strip = |input: u128, group: Option<u8>| crate::InputAudioStripStatus {
            input: id(input),
            gain_millidb: 0,
            balance_basis_points: 0,
            pan_basis_points: 0,
            group,
            muted: false,
            soloed: false,
            follow_video: true,
            delay_samples: 0,
            sends: fm_types::audio_bus::AudioSends::MASTER,
        };
        let strips = [strip(1, Some(1)), strip(2, None), strip(3, Some(3))];
        // Group 2 has no strips of its own but nests group 1.
        assert_eq!(
            group_members(&mixer, &strips),
            vec![(1, vec![id(1)]), (2, vec![id(1)]), (3, vec![id(3)])]
        );
        // Group 2 may not nest inside group 1, its own child.
        assert_eq!(parent_choices(&mixer, 2), vec![3, 4]);
        assert_eq!(parent_choices(&mixer, 1), vec![2, 3, 4]);
    }

    #[test]
    fn meter_math_maps_full_scale_and_floor() {
        assert!((meter_db(1_000_000) - 0.0).abs() < 1e-4);
        assert!((meter_db(500_000) + 6.0206).abs() < 1e-3);
        assert!(meter_db(0).is_infinite());
        assert!((meter_fraction(0.0) - 1.0).abs() < f32::EPSILON);
        assert!(meter_fraction(f32::NEG_INFINITY).abs() < f32::EPSILON);
        assert!(meter_fraction(-90.0).abs() < f32::EPSILON);
        assert!((meter_fraction(6.0) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn meter_scale_expands_toward_full_scale_and_inverts() {
        // Every tick sits on the travel, in order, with -18 dBFS below the
        // middle and more room per dB toward the top.
        let ticks: Vec<f32> = METER_TICKS_DB
            .iter()
            .map(|db| meter_fraction(*db))
            .collect();
        assert!(ticks.windows(2).all(|pair| pair[0] > pair[1]));
        assert!((meter_fraction(-18.0) - 0.44).abs() < 1e-6);
        assert!((meter_fraction(-21.0) - 0.38).abs() < 1e-6);
        let per_db =
            |high: f32, low: f32| (meter_fraction(high) - meter_fraction(low)) / (high - low);
        assert!(per_db(0.0, -6.0) > per_db(-6.0, -12.0));
        assert!(per_db(-24.0, -36.0) > per_db(-48.0, -60.0));
        // The inverse maps every level back.
        let mut db = -60.0_f32;
        while db <= 0.0 {
            assert!((meter_db_at(meter_fraction(db)) - db).abs() < 1e-3, "{db}");
            db += 0.5;
        }
        assert!((meter_db_at(-1.0) + 60.0).abs() < f32::EPSILON);
        assert!(meter_db_at(2.0).abs() < f32::EPSILON);
        assert!((meter_db_at(f32::NAN) + 60.0).abs() < f32::EPSILON);
    }

    #[test]
    fn meter_segments_follow_height_and_light_rms_then_peak() {
        assert_eq!(meter_segments(0.0), METER_MIN_SEGMENTS);
        assert_eq!(meter_segments(f32::NAN), METER_MIN_SEGMENTS);
        assert_eq!(meter_segments(200.0), 50);
        assert_eq!(meter_segments(5_000.0), METER_MAX_SEGMENTS);
        assert_eq!(segment_light(0.1, 0.5, 0.7), SegmentLight::Rms);
        assert_eq!(segment_light(0.5, 0.5, 0.7), SegmentLight::Peak);
        assert_eq!(segment_light(0.69, 0.5, 0.7), SegmentLight::Peak);
        assert_eq!(segment_light(0.7, 0.5, 0.7), SegmentLight::Unlit);
        // A silent bar lights nothing; a peak below RMS adds no peak band.
        assert_eq!(segment_light(0.0, 0.0, 0.0), SegmentLight::Unlit);
        assert_eq!(segment_light(0.3, 0.5, 0.2), SegmentLight::Rms);
        assert_eq!(segment_light(0.6, 0.5, 0.2), SegmentLight::Unlit);
    }

    #[test]
    fn crowded_scale_labels_are_dropped_but_the_ends_stay() {
        let all = |height: f32| -> Vec<f32> {
            labelled_meter_ticks(&METER_TICKS_DB, 0.0, height, METER_LABEL_SPACING)
                .into_iter()
                .map(|(db, _)| db)
                .collect()
        };
        assert_eq!(all(600.0), METER_TICKS_DB.to_vec());
        let short = all(110.0);
        assert_eq!(short.first(), Some(&0.0));
        assert_eq!(short.last(), Some(&-60.0));
        assert!(short.len() < METER_TICKS_DB.len());
        let ys: Vec<f32> = labelled_meter_ticks(&METER_TICKS_DB, 0.0, 110.0, METER_LABEL_SPACING)
            .into_iter()
            .map(|(_, y)| y)
            .collect();
        assert!(
            ys.windows(2)
                .all(|pair| pair[1] - pair[0] >= METER_LABEL_SPACING)
        );
    }

    #[test]
    fn fader_taper_is_monotonic_and_round_trips_on_the_gain_step() {
        assert!(fader_position(-96_000).abs() < f32::EPSILON);
        assert!((fader_position(24_000) - 1.0).abs() < f32::EPSILON);
        assert!((fader_position(0) - 0.72).abs() < 1e-6);
        assert!((fader_position(-15_000) - 0.495).abs() < 1e-6);
        // Out-of-range gains clamp to the travel ends.
        assert!(fader_position(-200_000).abs() < f32::EPSILON);
        assert!((fader_position(90_000) - 1.0).abs() < f32::EPSILON);
        let mut previous = -1.0;
        for mdb in (-96_000..=24_000).step_by(100) {
            let position = fader_position(mdb);
            assert!(position > previous, "{mdb}");
            previous = position;
            assert_eq!(fader_mdb(position), mdb, "{mdb}");
        }
        assert_eq!(fader_mdb(0.0), -96_000);
        assert_eq!(fader_mdb(1.0), 24_000);
        assert_eq!(fader_mdb(0.72), 0);
        assert_eq!(fader_mdb(-3.0), -96_000);
        assert_eq!(fader_mdb(f32::NAN), -96_000);
        // Unity sits in the upper third, with most travel near it.
        assert!(fader_position(-10_000) > 0.5);
    }

    #[test]
    fn fader_ticks_sit_on_the_travel_in_order() {
        let positions: Vec<f32> = FADER_TICKS
            .iter()
            .map(|(mdb, _)| fader_position(*mdb))
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] > pair[1]));
        assert_eq!(FADER_TICKS[1], (0, "0"));
        let meter: Vec<f32> = METER_TICKS_DB
            .iter()
            .map(|db| meter_fraction(*db))
            .collect();
        assert!((meter[0] - 1.0).abs() < f32::EPSILON);
        assert!(meter.last().unwrap().abs() < f32::EPSILON);
    }

    #[test]
    fn gain_and_clip_labels() {
        assert_eq!(format_gain(Locale::ENGLISH, 0), "+0.0 dB");
        assert_eq!(format_gain(Locale::ENGLISH, -6_500), "-6.5 dB");
        assert_eq!(format_gain(Locale::ENGLISH, 12_000), "+12.0 dB");
        assert_eq!(format_gain(Locale::ENGLISH, -96_000), "-inf dB");
        let en = Locale::ENGLISH;
        assert_eq!(clip_reset_label(en, 0), None);
        assert_eq!(clip_reset_label(en, 1).as_deref(), Some("RESET CLIP"));
        assert_eq!(clip_reset_label(en, 3).as_deref(), Some("RESET 3 CLIPS"));
        let spanish = Locale::new(crate::i18n::Language::Spanish);
        assert_eq!(
            clip_reset_label(spanish, 2).as_deref(),
            Some("BORRAR 2 CLIPS")
        );
    }

    #[test]
    fn balance_formatting_round_trips() {
        assert_eq!(format_balance(0.0), "C");
        assert_eq!(format_balance(-2_500.0), "L25");
        assert_eq!(format_balance(10_000.0), "R100");
        assert_eq!(parse_balance("c"), Some(0.0));
        assert_eq!(parse_balance("L25"), Some(-2_500.0));
        assert_eq!(parse_balance(" r 40 "), Some(4_000.0));
        assert_eq!(parse_balance("-10"), Some(-1_000.0));
        assert_eq!(parse_balance("left"), None);
    }

    #[test]
    fn typed_gain_and_balance_refuse_not_a_number() {
        // `NaN` parses as an f64; the entries would store it as 0 (unity
        // gain, centre balance) instead of refusing the text.
        assert_eq!(parse_gain(Locale::ENGLISH, "-6.5 dB"), Some(-6_500.0));
        assert_eq!(parse_gain(Locale::ENGLISH, " +3db "), Some(3_000.0));
        assert_eq!(parse_gain(Locale::ENGLISH, "-inf"), Some(f64::NEG_INFINITY));
        assert_eq!(parse_gain(Locale::ENGLISH, "loud"), None);
        assert_eq!(parse_gain(Locale::ENGLISH, "NaN"), None);
        assert_eq!(parse_gain(Locale::ENGLISH, "nan dB"), None);
        assert_eq!(parse_balance("NaN"), None);
        assert_eq!(parse_balance("Lnan"), None);
        assert_eq!(parse_balance("R inf"), Some(f64::INFINITY));
    }

    #[test]
    fn meter_tooltips_format_levels_and_floor() {
        assert_eq!(format_db(Locale::ENGLISH, -6.02), "-6.0 dB");
        assert_eq!(format_db(Locale::ENGLISH, 0.0), "+0.0 dB");
        assert_eq!(format_db(Locale::ENGLISH, f32::NEG_INFINITY), "-inf dB");
        assert_eq!(format_db(Locale::ENGLISH, -60.0), "-inf dB");
    }

    #[test]
    fn levels_use_the_locale_decimal_mark_and_parse_back() {
        let spanish = Locale::new(crate::i18n::Language::Spanish);
        assert_eq!(format_gain(spanish, -6_500), "-6,5 dB");
        assert_eq!(format_gain(spanish, -96_000), "-inf dB");
        assert_eq!(format_db(spanish, -6.02), "-6,0 dB");
        // The formatted text round-trips, and a typed `.` still works.
        assert_eq!(parse_gain(spanish, "-6,5 dB"), Some(-6_500.0));
        assert_eq!(parse_gain(spanish, "+3.5"), Some(3_500.0));
        assert_eq!(parse_gain(spanish, "-inf dB"), Some(f64::NEG_INFINITY));
        // English never reads a comma as a decimal mark.
        assert_eq!(parse_gain(Locale::ENGLISH, "-6,5 dB"), None);
    }

    #[test]
    fn fine_scales_keep_the_coarse_marks_in_order() {
        let positions: Vec<f32> = FINE_FADER_TICKS
            .iter()
            .map(|(mdb, _)| fader_position(*mdb))
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] > pair[1]));
        assert!(FINE_METER_TICKS_DB.windows(2).all(|pair| pair[0] > pair[1]));
        for tick in FADER_TICKS {
            assert!(FINE_FADER_TICKS.contains(&tick), "{tick:?}");
        }
        for db in METER_TICKS_DB {
            assert!(FINE_METER_TICKS_DB.contains(&db), "{db}");
        }
        // A tall meter labels every fine mark; a short one keeps the ends.
        let tall = labelled_meter_ticks(&FINE_METER_TICKS_DB, 0.0, 800.0, METER_LABEL_SPACING);
        assert_eq!(tall.len(), FINE_METER_TICKS_DB.len());
        // The meter well grows with its bars.
        assert!(meter_width(2, 10.0) > meter_width(2, 5.0));
        assert!((meter_width(2, 5.0) - 22.0).abs() < f32::EPSILON);
    }

    #[test]
    fn bounded_label_cuts_on_a_character_boundary() {
        let ascii = "a".repeat(MAX_LABEL_BYTES + 8);
        assert_eq!(bounded_label(&ascii).len(), MAX_LABEL_BYTES);
        let multibyte = "é".repeat(MAX_LABEL_BYTES);
        let bounded = bounded_label(&multibyte);
        assert!(bounded.len() <= MAX_LABEL_BYTES);
        assert!(bounded.len().is_multiple_of(2));
        assert!(bounded.chars().all(|ch| ch == 'é'));
    }

    #[test]
    fn stale_meter_label_formats_age_and_locale() {
        assert_eq!(
            stale_meter_label(Locale::ENGLISH, 1_049),
            "METERS STALE · 1.0 s"
        );
        let spanish = Locale::new(crate::i18n::Language::Spanish);
        assert_eq!(
            stale_meter_label(spanish, 2_400),
            "MEDIDORES OBSOLETOS · 2,4 s"
        );
    }

    #[test]
    fn strips_share_the_panel_width_up_to_the_widest_strip() {
        // A maximised mixer: six strips grow to the widest strip, with tall
        // faders, fine scales, and wide meter bars.
        let big = strip_layout(1_900.0, 1_000.0, 6, false);
        assert!((big.width - MAX_STRIP_WIDTH).abs() < f32::EPSILON);
        assert!((big.fader_height - 786.0).abs() < f32::EPSILON);
        assert!(big.fine_scale());
        assert!((big.bar_width() - 10.0).abs() < f32::EPSILON);
        assert_eq!(big.fader_cap(), (40.0, 18.0));
        assert_eq!(big.meter_ticks(), &FINE_METER_TICKS_DB);
        assert_eq!(big.fader_ticks(), &FINE_FADER_TICKS);
        // A mid-sized dock: the strips widen to fill it exactly.
        let mid = strip_layout(1_100.0, 600.0, 6, false);
        assert!((mid.width - 128.0).abs() < f32::EPSILON);
        assert!((mid.inner_width() - 118.0).abs() < f32::EPSILON);
        assert!((mid.fader_height - 386.0).abs() < f32::EPSILON);
        // A narrow dock: compact strips with the coarse scales.
        let compact = strip_layout(600.0, 250.0, 6, false);
        assert!((compact.width - STRIP_WIDTH).abs() < f32::EPSILON);
        assert!((compact.fader_height - MIN_FADER_HEIGHT).abs() < f32::EPSILON);
        assert!(!compact.fine_scale());
        assert!((compact.bar_width() - 5.0).abs() < f32::EPSILON);
        assert_eq!(compact.fader_cap(), FADER_CAP);
        assert_eq!(compact.meter_ticks(), &METER_TICKS_DB);
        assert_eq!(compact.fader_ticks(), &FADER_TICKS);
        // The typed entries take their rows from the faders; a very tall
        // panel stops the faders at the longest travel.
        let details = strip_layout(1_100.0, 600.0, 6, true);
        assert!((mid.fader_height - details.fader_height - ENTRY_ROWS_HEIGHT).abs() < 1.0);
        assert!((details.width - mid.width).abs() < f32::EPSILON);
        let tall = strip_layout(1_100.0, 3_000.0, 6, false);
        assert!((tall.fader_height - MAX_FADER_HEIGHT).abs() < f32::EPSILON);
        // The minimum dock width keeps one input strip beside Master.
        assert!((mixer_width(1) - 214.0).abs() < f32::EPSILON);
    }

    #[test]
    fn strips_scroll_only_when_compact_strips_do_not_fit() {
        for panel_width in [400.0_f32, 700.0, 1_000.0, 1_366.0, 1_920.0, 2_560.0] {
            for strips in 0..=24 {
                let layout = strip_layout(panel_width, 700.0, strips, false);
                assert!(layout.width >= STRIP_WIDTH && layout.width <= MAX_STRIP_WIDTH);
                // The pinned Monitor and Master strips sit at the right.
                let room = (panel_width - 2.0 * layout.pitch()).max(layout.width);
                let viewport = whole_strips_width(room, strips, layout.pitch());
                #[allow(clippy::cast_precision_loss)] // tiny counts
                let content = strips as f32 * layout.pitch() - STRIP_GAP;
                let scrolls = content > viewport;
                // Strips wider than compact always fit without scrolling.
                if layout.width > STRIP_WIDTH {
                    assert!(!scrolls, "{panel_width} px, {strips} strips");
                }
                // Scrolling shows only whole strips.
                if scrolls {
                    let whole = (viewport + STRIP_GAP) / layout.pitch();
                    assert!((whole - whole.round()).abs() < 1e-3, "{whole}");
                }
            }
        }
        // Twenty strips in a 1100 px dock: compact strips, eleven visible.
        let layout = strip_layout(1_100.0, 600.0, 20, false);
        assert!((layout.width - STRIP_WIDTH).abs() < f32::EPSILON);
        let room = 1_100.0 - 2.0 * layout.pitch();
        assert!((whole_strips_width(room, 20, layout.pitch()) - (10.0 * 90.0 - 6.0)).abs() < 0.01);
    }

    #[test]
    fn mixer_gate_notice_and_loudness_selection_follow_state() {
        assert!(meters_unavailable(
            false,
            StudioConnectionStatus::Ready,
            true
        ));
        assert!(!meters_unavailable(
            true,
            StudioConnectionStatus::Ready,
            true
        ));
        assert!(!meters_unavailable(
            false,
            StudioConnectionStatus::Connecting,
            true
        ));
        assert!(!meters_unavailable(
            false,
            StudioConnectionStatus::Ready,
            false
        ));
        assert_eq!(refusal_reason(None), Msg::ReasonStateDisallows.en());
        assert_eq!(
            refusal_reason(Some(Refusal::NoConnection)),
            "there is no control connection"
        );

        let meter = |target| AudioLoudnessMeter {
            target,
            momentary_millilufs: Some(-20_000),
            short_term_millilufs: None,
            integrated_millilufs: Some(-18_000),
            true_peak_millidbtp: None,
            max_true_peak_millidbtp: None,
            loudness_range_millilu: None,
        };
        let message = AudioMetersMessage {
            server: fm_protocol::ServerIdentity {
                engine_id: "e".into(),
                project_id: "p".into(),
                state_epoch: 1,
                log_id: "l".into(),
            },
            sequence: 1,
            frame: 1,
            start_sample: 0,
            end_sample: 0,
            master: Vec::new(),
            inputs: Vec::new(),
            monitor: None,
            dynamics: Vec::new(),
            loudness: vec![meter(fm_protocol::AudioDspTarget::Master)],
            aux: Vec::new(),
        };
        assert_eq!(
            loudness_for(Some(&message), StripDspTarget::Master),
            Some(meter(fm_protocol::AudioDspTarget::Master))
        );
        assert_eq!(
            loudness_for(
                Some(&message),
                StripDspTarget::Input(fm_types::InputId::new(
                    core::num::NonZeroU128::new(1).unwrap()
                ))
            ),
            None
        );
        assert_eq!(loudness_for(None, StripDspTarget::Master), None);
    }

    #[test]
    fn monitor_output_device_labels_missing_and_hover_are_localized() {
        let device = AudioOutputDevice {
            device: "hw:1".into(),
            description: String::new(),
            channels: Some(2),
            default: true,
        };
        assert_eq!(
            output_device_label(Locale::ENGLISH, &device),
            "hw:1 · 2 ch · default"
        );
        let inventory = AudioOutputInventory::simulated();
        assert_eq!(missing_output(Some("default"), Some(&inventory)), None);
        assert_eq!(missing_output(Some("USB"), Some(&inventory)), Some("USB"));
        assert_eq!(missing_output(Some("default"), None), None);
        let unsupported = AudioOutputInventory::unsupported();
        assert_eq!(missing_output(Some("default"), Some(&unsupported)), None);
        let errored = AudioOutputInventory {
            error: Some("boom".into()),
            ..inventory.clone()
        };
        assert_eq!(missing_output(Some("USB"), Some(&errored)), None);

        let en = Locale::ENGLISH;
        let waiting = output_picker_hover(en, None, None);
        assert!(
            waiting.starts_with(Msg::MonitorPickerHover.en()),
            "{waiting}"
        );
        assert!(
            waiting.ends_with(Msg::MonitorPickListingHover.en()),
            "{waiting}"
        );
        let error_hover = output_picker_hover(en, Some(&errored), Some("USB"));
        assert!(error_hover.contains("boom"), "{error_hover}");
        assert!(error_hover.contains("USB is chosen"), "{error_hover}");
        assert_eq!(
            output_picker_hover(en, Some(&inventory), None),
            Msg::MonitorPickerHover.en()
        );
        let spanish = Locale::new(crate::i18n::Language::Spanish);
        assert!(
            output_picker_hover(spanish, None, None)
                .starts_with(spanish.text(Msg::MonitorPickerHover))
        );
    }
}
