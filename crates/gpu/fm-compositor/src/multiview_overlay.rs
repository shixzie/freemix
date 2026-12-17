//! Deterministic pixel overlays for multiview outputs (SW-011).
//!
//! Labels, tally borders, clocks, and stereo audio meters are drawn over the
//! composited multiview frame with a built-in 5x7 bitmap font. Every overlay
//! is clipped to its cell or the canvas, so tiny multiview canvases and long
//! labels never panic or bleed outside their geometry.

use std::collections::BTreeMap;

use fm_video::{FrameError, ImageFrame, Rgba8};

use crate::multiview::{GridCell, MultiviewOverlays, MultiviewSource};

/// Most characters of one cell label drawn.
pub const MAX_MULTIVIEW_LABEL_CHARS: usize = 64;
/// Most characters of the multiview clock drawn.
pub const MAX_MULTIVIEW_CLOCK_CHARS: usize = 32;

const GLYPH_WIDTH: u32 = 5;
const GLYPH_HEIGHT: u32 = 7;
const GLYPH_ADVANCE: u32 = GLYPH_WIDTH + 1;
const LABEL_BACKGROUND: Rgba8 = Rgba8::new(0, 0, 0, 160);
const WHITE: Rgba8 = Rgba8::new(255, 255, 255, 255);

/// One cell's tally state in a multiview overlay.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MultiviewTally {
    /// No tally border.
    #[default]
    Off,
    /// The cell carries Program: a red border.
    Program,
    /// The cell carries Preview: a green border.
    Preview,
}

/// One cell's stereo audio meter levels, each `0..=255`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MultiviewAudioMeter {
    pub left: u8,
    pub right: u8,
}

impl MultiviewAudioMeter {
    /// Both channels silent.
    pub const SILENT: Self = Self { left: 0, right: 0 };

    #[must_use]
    pub const fn new(left: u8, right: u8) -> Self {
        Self { left, right }
    }
}

/// Overlay data for one rendered multiview frame.
///
/// `labels`, `tally`, and `meters` are keyed by each displayed cell's
/// [`MultiviewSource`]. A missing label falls back to the source's default
/// label, a missing tally is [`MultiviewTally::Off`], and a missing meter is
/// silent. An explicit empty label hides that cell's label.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MultiviewOverlayState {
    pub labels: BTreeMap<MultiviewSource, String>,
    pub tally: BTreeMap<MultiviewSource, MultiviewTally>,
    pub meters: BTreeMap<MultiviewSource, MultiviewAudioMeter>,
    /// Clock text shown in the top-right corner when the clocks flag is set.
    pub clock: Option<String>,
}

impl MultiviewOverlayState {
    /// Empty overlay state: no labels, off tally, silent meters, no clock.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_label(mut self, source: MultiviewSource, label: impl Into<String>) -> Self {
        self.labels.insert(source, label.into());
        self
    }

    #[must_use]
    pub fn with_tally(mut self, source: MultiviewSource, tally: MultiviewTally) -> Self {
        self.tally.insert(source, tally);
        self
    }

    #[must_use]
    pub fn with_meter(mut self, source: MultiviewSource, meter: MultiviewAudioMeter) -> Self {
        self.meters.insert(source, meter);
        self
    }

    #[must_use]
    pub fn with_clock(mut self, clock: impl Into<String>) -> Self {
        self.clock = Some(clock.into());
        self
    }
}

/// Draws every enabled overlay over `frame`, returning a new frame with the
/// same geometry and stride.
pub(crate) fn draw_multiview_overlays(
    frame: &ImageFrame,
    cells: &[GridCell],
    sources: &[MultiviewSource],
    flags: MultiviewOverlays,
    meter_sources: &[MultiviewSource],
    state: &MultiviewOverlayState,
) -> Result<ImageFrame, FrameError> {
    let mut pixels = frame.pixels().to_vec();
    let width = frame.width();
    let height = frame.height();
    let stride = frame.stride();
    let canvas = Rect::new(0, 0, width, height);
    {
        let mut drawing = Canvas {
            pixels: &mut pixels,
            width,
            height,
            stride,
        };
        for (cell, source) in cells.iter().zip(sources) {
            let clip = Rect::new(cell.x, cell.y, cell.width, cell.height);
            if flags.labels
                && let Some(label) = overlay_label(state, *source)
            {
                draw_label(&mut drawing, cell, clip, &label);
            }
            if flags.meters && meter_sources.contains(source) {
                let meter = state.meters.get(source).copied().unwrap_or_default();
                draw_meter(&mut drawing, cell, clip, meter);
            }
            if flags.tally {
                let tally = state.tally.get(source).copied().unwrap_or_default();
                draw_tally(&mut drawing, clip, tally);
            }
        }
        if flags.clocks
            && let Some(clock) = state.clock.as_deref()
            && !clock.is_empty()
        {
            draw_clock(&mut drawing, canvas, clock);
        }
    }
    ImageFrame::new(width, height, stride, pixels)
}

pub(crate) fn overlay_label(
    state: &MultiviewOverlayState,
    source: MultiviewSource,
) -> Option<String> {
    match state.labels.get(&source) {
        Some(label) if label.is_empty() => None,
        Some(label) => Some(label.clone()),
        None => Some(source.default_label()),
    }
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Rect {
    const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    const fn contains(self, x: u32, y: u32) -> bool {
        x >= self.x
            && y >= self.y
            && x < self.x.saturating_add(self.width)
            && y < self.y.saturating_add(self.height)
    }
}

struct Canvas<'a> {
    pixels: &'a mut [u8],
    width: u32,
    height: u32,
    stride: usize,
}

impl Canvas<'_> {
    fn blend(&mut self, clip: Rect, x: u32, y: u32, color: Rgba8) {
        if !clip.contains(x, y) || x >= self.width || y >= self.height {
            return;
        }
        let Ok(x) = usize::try_from(x) else {
            return;
        };
        let Ok(y) = usize::try_from(y) else {
            return;
        };
        let Some(offset) = y
            .checked_mul(self.stride)
            .and_then(|offset| offset.checked_add(x.checked_mul(4)?))
        else {
            return;
        };
        let Some(destination) = self.pixels.get_mut(offset..offset + 4) else {
            return;
        };
        let source = color.to_bytes();
        let alpha = u32::from(source[3]);
        if alpha == u8::MAX.into() {
            destination.copy_from_slice(&source);
            return;
        }
        if alpha == 0 {
            return;
        }
        let inverse = 255 - alpha;
        for channel in 0..4 {
            let blended = u32::from(source[channel])
                + (u32::from(destination[channel]) * inverse + 127) / 255;
            destination[channel] = u8::try_from(blended.min(255)).unwrap_or(u8::MAX);
        }
    }

    fn fill(&mut self, clip: Rect, x: u32, y: u32, width: u32, height: u32, color: Rgba8) {
        let left = x.max(clip.x);
        let top = y.max(clip.y);
        let right = x
            .saturating_add(width)
            .min(clip.x.saturating_add(clip.width))
            .min(self.width);
        let bottom = y
            .saturating_add(height)
            .min(clip.y.saturating_add(clip.height))
            .min(self.height);
        for row in top..bottom {
            for column in left..right {
                self.blend(clip, column, row, color);
            }
        }
    }
}

fn text_width(text: &str, limit: usize) -> u32 {
    let count = u32::try_from(text.chars().take(limit).count()).unwrap_or(0);
    if count == 0 {
        0
    } else {
        count.saturating_mul(GLYPH_ADVANCE).saturating_sub(1)
    }
}

#[allow(clippy::too_many_arguments)] // canvas, clip, origin, text, limit, foreground, background
fn draw_text(
    canvas: &mut Canvas<'_>,
    clip: Rect,
    x: u32,
    y: u32,
    text: &str,
    limit: usize,
    foreground: Rgba8,
    background: Option<Rgba8>,
) {
    let width = text_width(text, limit);
    if width == 0 {
        return;
    }
    if let Some(background) = background {
        canvas.fill(
            clip,
            x.saturating_sub(2),
            y.saturating_sub(2),
            width.saturating_add(4),
            GLYPH_HEIGHT.saturating_add(4),
            background,
        );
    }
    for (index, character) in text.chars().take(limit).enumerate() {
        let Ok(offset) = u32::try_from(index) else {
            break;
        };
        let origin_x = x.saturating_add(offset.saturating_mul(GLYPH_ADVANCE));
        let rows = glyph(character);
        for (row_index, row) in rows.iter().enumerate() {
            let Ok(row_offset) = u32::try_from(row_index) else {
                break;
            };
            for column in 0..GLYPH_WIDTH {
                if row & (1 << (GLYPH_WIDTH - 1 - column)) != 0 {
                    canvas.blend(
                        clip,
                        origin_x.saturating_add(column),
                        y.saturating_add(row_offset),
                        foreground,
                    );
                }
            }
        }
    }
}

fn draw_label(canvas: &mut Canvas<'_>, cell: &GridCell, clip: Rect, label: &str) {
    let x = if cell.width > 8 {
        cell.x.saturating_add(4)
    } else {
        cell.x
    };
    let y = if cell.height > 8 {
        cell.y.saturating_add(4)
    } else {
        cell.y
    };
    draw_text(
        canvas,
        clip,
        x,
        y,
        label,
        MAX_MULTIVIEW_LABEL_CHARS,
        WHITE,
        Some(LABEL_BACKGROUND),
    );
}

fn draw_tally(canvas: &mut Canvas<'_>, clip: Rect, tally: MultiviewTally) {
    let color = match tally {
        MultiviewTally::Off => return,
        MultiviewTally::Program => Rgba8::new(255, 0, 0, 255),
        MultiviewTally::Preview => Rgba8::new(0, 255, 0, 255),
    };
    let thickness = if clip.width >= 4 && clip.height >= 4 {
        2
    } else {
        1
    };
    let right = clip.x.saturating_add(clip.width);
    let bottom = clip.y.saturating_add(clip.height);
    canvas.fill(
        clip,
        clip.x,
        clip.y,
        clip.width,
        thickness.min(clip.height),
        color,
    );
    canvas.fill(
        clip,
        clip.x,
        bottom.saturating_sub(thickness),
        clip.width,
        thickness.min(clip.height),
        color,
    );
    canvas.fill(
        clip,
        clip.x,
        clip.y,
        thickness.min(clip.width),
        clip.height,
        color,
    );
    canvas.fill(
        clip,
        right.saturating_sub(thickness),
        clip.y,
        thickness.min(clip.width),
        clip.height,
        color,
    );
}

fn draw_meter(canvas: &mut Canvas<'_>, cell: &GridCell, clip: Rect, meter: MultiviewAudioMeter) {
    let available = cell.height.saturating_sub(8).min(48);
    if available < 4 || cell.width < 12 {
        return;
    }
    let top = cell.y.saturating_add(4);
    let bars_x = cell.x.saturating_add(cell.width).saturating_sub(11);
    let bottom_margin = cell.y.saturating_add(cell.height).saturating_sub(4);
    let bottom = bottom_margin.min(top.saturating_add(available));
    let height = bottom.saturating_sub(top);
    if height < 4 {
        return;
    }
    for (channel, level) in [meter.left, meter.right].into_iter().enumerate() {
        let Ok(offset) = u32::try_from(channel) else {
            continue;
        };
        let x = bars_x.saturating_add(offset.saturating_mul(4));
        canvas.fill(clip, x, top, 3, height, LABEL_BACKGROUND);
        let filled = (u32::from(level) * height / 255).min(height);
        for row in 0..filled {
            let y = bottom.saturating_sub(row + 1);
            let color = if row.saturating_mul(100) < height.saturating_mul(70) {
                Rgba8::new(0, 220, 0, 255)
            } else if row.saturating_mul(100) < height.saturating_mul(88) {
                Rgba8::new(240, 200, 0, 255)
            } else {
                Rgba8::new(240, 40, 40, 255)
            };
            canvas.fill(clip, x, y, 3, 1, color);
        }
    }
}

fn draw_clock(canvas: &mut Canvas<'_>, canvas_clip: Rect, clock: &str) {
    let width = text_width(clock, MAX_MULTIVIEW_CLOCK_CHARS);
    if width == 0 {
        return;
    }
    let x = if canvas.width >= width.saturating_add(8) {
        canvas.width - width - 8
    } else {
        0
    };
    let y = if canvas.height > 8 { 4 } else { 0 };
    draw_text(
        canvas,
        canvas_clip,
        x,
        y,
        clock,
        MAX_MULTIVIEW_CLOCK_CHARS,
        WHITE,
        Some(LABEL_BACKGROUND),
    );
}

/// Built-in uppercase 5x7 glyphs; lowercase maps to uppercase and unknown
/// characters draw as `?`.
#[allow(clippy::too_many_lines)] // the complete compact bitmap font table
pub(crate) fn glyph(character: char) -> [u8; 7] {
    match character.to_ascii_uppercase() {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        ':' => [
            0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '_' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111,
        ],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        '+' => [
            0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
        ],
        '%' => [
            0b11001, 0b11001, 0b00010, 0b00100, 0b01000, 0b10011, 0b10011,
        ],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '[' => [
            0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110,
        ],
        ']' => [
            0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110,
        ],
        '#' => [
            0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010,
        ],
        '=' => [
            0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000,
        ],
        '*' => [
            0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000,
        ],
        ',' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000,
        ],
        '\'' => [
            0b00100, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000,
        ],
        '<' => [
            0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010,
        ],
        '>' => [
            0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000,
        ],
        '&' => [
            0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101,
        ],
        '!' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
        ],
        _ => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b00000, 0b00100,
        ],
    }
}
