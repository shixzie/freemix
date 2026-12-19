//! Deterministic RGBA rendering of a scope monitor report.
//!
//! Selected scopes are laid out in up to two columns of fixed-size panels
//! (waveform, parade, vectorscope, histogram). Rendering uses integer
//! occupancy scaling and fixed colors, so the same report always produces
//! identical pixels and no external graphics stack is needed.

use core::fmt;

use fm_video::{ImageFrame, Rgba8};

use crate::{HistogramChannel, RgbChannel, ScopeMonitorReport};

/// Width of one rendered scope panel in pixels.
pub const SCOPE_PANEL_WIDTH: u32 = 256;
/// Height of one rendered scope panel in pixels.
pub const SCOPE_PANEL_HEIGHT: u32 = 192;
/// Gap between rendered scope panels in pixels.
pub const SCOPE_PANEL_GAP: u32 = 8;

const BACKGROUND: Rgba8 = Rgba8::new(6, 6, 10, 255);
const PANEL_BACKGROUND: Rgba8 = Rgba8::new(14, 14, 18, 255);
const PANEL_BORDER: Rgba8 = Rgba8::new(60, 60, 70, 255);

/// Why a scope report cannot be rendered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScopeRenderError {
    /// The report selected no scopes, so it has no panels to draw.
    NoScopes,
    /// The rendered canvas could not be constructed.
    InvalidImage,
}

impl fmt::Display for ScopeRenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NoScopes => "scope report has no selected scopes",
            Self::InvalidImage => "scope report image dimensions are invalid",
        })
    }
}

impl std::error::Error for ScopeRenderError {}

/// Renders the selected scopes of `report` into one deterministic RGBA image.
///
/// Panels are ordered waveform, parade, vectorscope, histogram and placed
/// left to right in rows of at most two, separated by [`SCOPE_PANEL_GAP`].
///
/// # Errors
///
/// Returns [`ScopeRenderError::NoScopes`] when the report has no selected
/// scope results, or [`ScopeRenderError::InvalidImage`] if the fixed canvas
/// cannot be constructed.
pub fn render_scope_report(report: &ScopeMonitorReport) -> Result<ImageFrame, ScopeRenderError> {
    let mut panels = Vec::new();
    if let Some(waveform) = report.waveform() {
        panels.push(render_waveform(waveform));
    }
    if let Some(parade) = report.parade() {
        panels.push(render_parade(parade));
    }
    if let Some(vectorscope) = report.vectorscope() {
        panels.push(render_vectorscope(vectorscope));
    }
    if let Some(histogram) = report.histogram() {
        panels.push(render_histogram(histogram));
    }
    if panels.is_empty() {
        return Err(ScopeRenderError::NoScopes);
    }
    let count = u32::try_from(panels.len()).unwrap_or(4);
    let columns = count.min(2);
    let rows = count.div_ceil(2);
    let width = columns * SCOPE_PANEL_WIDTH + (columns - 1) * SCOPE_PANEL_GAP;
    let height = rows * SCOPE_PANEL_HEIGHT + (rows - 1) * SCOPE_PANEL_GAP;
    let pixel_count =
        usize::try_from(width * height).map_err(|_| ScopeRenderError::InvalidImage)?;
    let mut pixels = vec![BACKGROUND; pixel_count];
    for (index, panel) in panels.iter().enumerate() {
        let index = u32::try_from(index).map_err(|_| ScopeRenderError::InvalidImage)?;
        let origin_x = (index % 2) * (SCOPE_PANEL_WIDTH + SCOPE_PANEL_GAP);
        let origin_y = (index / 2) * (SCOPE_PANEL_HEIGHT + SCOPE_PANEL_GAP);
        for y in 0..SCOPE_PANEL_HEIGHT {
            for x in 0..SCOPE_PANEL_WIDTH {
                let source = usize::try_from(y * SCOPE_PANEL_WIDTH + x)
                    .map_err(|_| ScopeRenderError::InvalidImage)?;
                let target = usize::try_from((origin_y + y) * width + origin_x + x)
                    .map_err(|_| ScopeRenderError::InvalidImage)?;
                pixels[target] = panel[source];
            }
        }
    }
    let bytes = pixels
        .into_iter()
        .flat_map(Rgba8::to_bytes)
        .collect::<Vec<_>>();
    let stride =
        usize::try_from(width.saturating_mul(4)).map_err(|_| ScopeRenderError::InvalidImage)?;
    ImageFrame::new(width, height, stride, bytes).map_err(|_| ScopeRenderError::InvalidImage)
}

fn panel_index(x: u32, y: u32) -> usize {
    usize::try_from(y * SCOPE_PANEL_WIDTH + x).unwrap_or(0)
}

fn blank_panel() -> Vec<Rgba8> {
    let mut panel = vec![
        PANEL_BACKGROUND;
        usize::try_from(SCOPE_PANEL_WIDTH * SCOPE_PANEL_HEIGHT).unwrap_or(0)
    ];
    for x in 0..SCOPE_PANEL_WIDTH {
        panel[panel_index(x, 0)] = PANEL_BORDER;
        panel[panel_index(x, SCOPE_PANEL_HEIGHT - 1)] = PANEL_BORDER;
    }
    for y in 0..SCOPE_PANEL_HEIGHT {
        panel[panel_index(0, y)] = PANEL_BORDER;
        panel[panel_index(SCOPE_PANEL_WIDTH - 1, y)] = PANEL_BORDER;
    }
    panel
}

fn scale_intensity(count: u32, peak: u32) -> u8 {
    if count == 0 || peak == 0 {
        return 0;
    }
    let scaled = 64_u64 + u64::from(count.min(peak)) * 191 / u64::from(peak);
    u8::try_from(scaled.min(255)).unwrap_or(255)
}

fn render_waveform(waveform: &crate::LumaWaveform) -> Vec<Rgba8> {
    let mut panel = blank_panel();
    let horizontal = waveform.horizontal_bins().max(1);
    let levels = waveform.level_bins().max(1);
    let peak = waveform.bin_statistics().peak_count;
    for y in 0..SCOPE_PANEL_HEIGHT {
        for x in 0..SCOPE_PANEL_WIDTH {
            let source_x = (x as usize * horizontal) / SCOPE_PANEL_WIDTH as usize;
            let level =
                ((SCOPE_PANEL_HEIGHT - 1 - y) as usize * levels) / SCOPE_PANEL_HEIGHT as usize;
            let count = waveform.bin(source_x, level).unwrap_or(0);
            if count > 0 {
                let intensity = scale_intensity(count, peak);
                panel[panel_index(x, y)] = Rgba8::new(intensity / 3, intensity, intensity / 2, 255);
            }
        }
    }
    panel
}

fn render_parade(parade: &crate::RgbParade) -> Vec<Rgba8> {
    let mut panel = blank_panel();
    let horizontal = parade.horizontal_bins().max(1);
    let levels = parade.level_bins().max(1);
    for y in 0..SCOPE_PANEL_HEIGHT {
        for x in 0..SCOPE_PANEL_WIDTH {
            let channel_index = (x * 3 / SCOPE_PANEL_WIDTH).min(2);
            let (channel, start, end) = match channel_index {
                0 => (RgbChannel::Red, 0, SCOPE_PANEL_WIDTH / 3),
                1 => (
                    RgbChannel::Green,
                    SCOPE_PANEL_WIDTH / 3,
                    2 * SCOPE_PANEL_WIDTH / 3,
                ),
                _ => (
                    RgbChannel::Blue,
                    2 * SCOPE_PANEL_WIDTH / 3,
                    SCOPE_PANEL_WIDTH,
                ),
            };
            let span = (end - start).max(1);
            let local_x = x.saturating_sub(start).min(span - 1);
            let source_x = (local_x as usize * horizontal) / span as usize;
            let level =
                ((SCOPE_PANEL_HEIGHT - 1 - y) as usize * levels) / SCOPE_PANEL_HEIGHT as usize;
            let count = parade.bin(channel, source_x, level).unwrap_or(0);
            if count > 0 {
                let peak = parade.bin_statistics(channel).peak_count;
                let intensity = scale_intensity(count, peak);
                panel[panel_index(x, y)] = match channel {
                    RgbChannel::Red => Rgba8::new(intensity, intensity / 4, intensity / 5, 255),
                    RgbChannel::Green => Rgba8::new(intensity / 5, intensity, intensity / 4, 255),
                    RgbChannel::Blue => Rgba8::new(intensity / 4, intensity / 3, intensity, 255),
                };
            }
        }
    }
    panel
}

fn render_vectorscope(vectorscope: &crate::Vectorscope) -> Vec<Rgba8> {
    let mut panel = blank_panel();
    let dimension = vectorscope.dimension().max(1);
    let side = SCOPE_PANEL_HEIGHT.min(SCOPE_PANEL_WIDTH);
    let left = (SCOPE_PANEL_WIDTH - side) / 2;
    let peak = vectorscope.bin_statistics().peak_count;
    for y in 0..side {
        for x in 0..side {
            let u = (x as usize * dimension) / side as usize;
            let v = ((side - 1 - y) as usize * dimension) / side as usize;
            let count = vectorscope.bin(u, v).unwrap_or(0);
            let px = left + x;
            if count > 0 {
                let intensity = scale_intensity(count, peak);
                panel[panel_index(px, y)] = Rgba8::new(intensity / 4, intensity, intensity, 255);
            }
        }
    }
    // Mark the neutral centre with a dim tick.
    let centre_x = left + side / 2;
    let centre_y = side / 2;
    panel[panel_index(centre_x, centre_y)] = PANEL_BORDER;
    panel
}

fn render_histogram(histogram: &crate::Histogram) -> Vec<Rgba8> {
    let mut panel = blank_panel();
    let bins = histogram.bin_count().max(1);
    let channels = [
        HistogramChannel::Luma,
        HistogramChannel::Red,
        HistogramChannel::Green,
        HistogramChannel::Blue,
    ];
    let width = SCOPE_PANEL_WIDTH / 4;
    let starts = [0, width, width * 2, width * 3];
    for (start, channel) in starts.into_iter().zip(channels) {
        let end = if start == width * 3 {
            SCOPE_PANEL_WIDTH
        } else {
            start + width
        };
        let span = (end - start).max(1);
        let peak = histogram.bin_statistics(channel).peak_count;
        let color = match channel {
            HistogramChannel::Luma => Rgba8::new(225, 225, 225, 255),
            HistogramChannel::Red => Rgba8::new(255, 90, 90, 255),
            HistogramChannel::Green => Rgba8::new(90, 255, 130, 255),
            HistogramChannel::Blue => Rgba8::new(110, 160, 255, 255),
        };
        for x in start..end {
            let local = x - start;
            let bin = (local as usize * bins) / span as usize;
            let count = histogram.bin(channel, bin).unwrap_or(0);
            if count == 0 || peak == 0 {
                continue;
            }
            let bar = u64::from(count) * u64::from(SCOPE_PANEL_HEIGHT) / u64::from(peak);
            let bar = u32::try_from(bar)
                .unwrap_or(SCOPE_PANEL_HEIGHT - 2)
                .min(SCOPE_PANEL_HEIGHT - 2);
            for row in 0..bar {
                let y = SCOPE_PANEL_HEIGHT - 1 - row;
                if y == 0 {
                    break;
                }
                panel[panel_index(x, y)] = color;
            }
        }
    }
    panel
}
