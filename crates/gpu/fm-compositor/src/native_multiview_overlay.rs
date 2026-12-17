//! Native GPU multiview overlays (SW-011).
//!
//! Labels, tally borders, clocks, and stereo audio meters are rasterized
//! over a GPU-composited multiview grid in one fullscreen pass. The fragment
//! shader decodes the canonical working texture to straight 8-bit sRGB
//! BT.709 codes, applies the same built-in 5x7 bitmap font and integer
//! overlay blending as the CPU reference ([`crate::multiview_overlay`]), and
//! encodes the result back to a premultiplied linear-light `Rgba16Float`
//! target. No per-frame CPU image or upload is involved.

use std::sync::LazyLock;

use fm_gpu::{
    NativeContext, NativeFullscreenBlend, NativeFullscreenPipeline,
    NativeFullscreenPipelineOptions, NativeSourceExtentPolicy, NativeTexture, ShaderDescriptor,
    ShaderLanguage, ShaderSource, ShaderStage, TextureFormat,
};

use crate::native::NativeCompositionError;
use crate::native_layer::WORKING_CODES_WGSL;
use crate::{
    GridCell, MAX_MULTIVIEW_CELLS, MultiviewAudioMeter, MultiviewOverlayState, MultiviewOverlays,
    MultiviewSource, MultiviewTally,
};

/// One overlay cell in uniform words: four vec4 rows (rect, flags, extra,
/// padding) plus a 64-character label.
const CELL_WORDS: usize = 76;
/// Uniform words preceding the cells: header (4), metadata (4), clock (32),
/// and the packed glyph table (256).
const CELLS_START: usize = 4 + 4 + 32 + 256;
const OVERLAY_UNIFORM_WORDS: usize = CELLS_START + MAX_MULTIVIEW_CELLS * CELL_WORDS;
const OVERLAY_UNIFORM_BYTES: usize = OVERLAY_UNIFORM_WORDS * 4;

const FLAG_LABELS: u32 = 1;
const FLAG_TALLY: u32 = 2;
const FLAG_CLOCKS: u32 = 4;
const FLAG_METERS: u32 = 8;

const OVERLAY_FRAGMENT_SHADER: &str = r"
struct OverlayUniform {
    header: vec4<u32>,
    clock_info: vec4<u32>,
    clock: array<vec4<u32>, 8>,
    glyphs: array<vec4<u32>, 64>,
    cells: array<vec4<u32>, 304>,
};

@group(0) @binding(0) var base_texture: texture_2d<f32>;
@group(0) @binding(1) var unused_texture: texture_2d<f32>;
@group(0) @binding(2) var<uniform> overlay: OverlayUniform;

fn lane(value: vec4<u32>, index: u32) -> u32 {
    if index == 0u {
        return value.x;
    }
    if index == 1u {
        return value.y;
    }
    if index == 2u {
        return value.z;
    }
    return value.w;
}

fn min_u32(left: u32, right: u32) -> u32 {
    if left < right {
        return left;
    }
    return right;
}

fn cell_word(cell: u32, word: u32) -> vec4<u32> {
    return overlay.cells[cell * 19u + word];
}

fn label_char(cell: u32, index: u32) -> u32 {
    return lane(cell_word(cell, 3u + index / 4u), index % 4u);
}

fn clock_char(index: u32) -> u32 {
    return lane(overlay.clock[index / 4u], index % 4u);
}

fn glyph_word(index: u32) -> u32 {
    return lane(overlay.glyphs[index / 4u], index % 4u);
}

// Rows 0..5 are packed as five bits each in word 0; row 6 is word 1.
fn glyph_row(code: u32, row: u32) -> u32 {
    let word = glyph_word(code * 2u + (row / 6u));
    if row < 6u {
        return (word >> (row * 5u)) & 31u;
    }
    return word & 31u;
}

fn blend(destination: vec4<u32>, source: vec4<u32>) -> vec4<u32> {
    if source.a == 255u {
        return source;
    }
    if source.a == 0u {
        return destination;
    }
    let inverse = 255u - source.a;
    return vec4<u32>(
        min_u32(255u, source.r + (destination.r * inverse + 127u) / 255u),
        min_u32(255u, source.g + (destination.g * inverse + 127u) / 255u),
        min_u32(255u, source.b + (destination.b * inverse + 127u) / 255u),
        min_u32(255u, source.a + (destination.a * inverse + 127u) / 255u),
    );
}

fn in_rect(rect: vec4<u32>, px: u32, py: u32) -> bool {
    return px >= rect.x && py >= rect.y && px < rect.x + rect.z && py < rect.y + rect.w;
}

// Blends one clipped rectangle over the straight 8-bit codes.
fn fill_pixel(
    codes: vec4<u32>,
    clip: vec4<u32>,
    px: u32,
    py: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    color: vec4<u32>,
) -> vec4<u32> {
    if !in_rect(clip, px, py) {
        return codes;
    }
    if px >= x && px < x + width && py >= y && py < y + height {
        return blend(codes, color);
    }
    return codes;
}

fn fill_rect(
    codes: vec4<u32>,
    clip: vec4<u32>,
    px: u32,
    py: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    color: vec4<u32>,
) -> vec4<u32> {
    return fill_pixel(codes, clip, px, py, x, y, width, height, color);
}

fn draw_text(
    codes_input: vec4<u32>,
    clip: vec4<u32>,
    px: u32,
    py: u32,
    x: u32,
    y: u32,
    len: u32,
    cell: u32,
    is_clock: bool,
) -> vec4<u32> {
    if len == 0u {
        return codes_input;
    }
    let width = len * 6u - 1u;
    var codes = fill_rect(
        codes_input,
        clip,
        px,
        py,
        x - min_u32(x, 2u),
        y - min_u32(y, 2u),
        width + 4u,
        11u,
        vec4<u32>(0u, 0u, 0u, 160u),
    );
    let white = vec4<u32>(255u, 255u, 255u, 255u);
    for (var index = 0u; index < len; index = index + 1u) {
        var character = 63u;
        if is_clock {
            character = clock_char(index);
        } else {
            character = label_char(cell, index);
        }
        let origin_x = x + index * 6u;
        for (var row = 0u; row < 7u; row = row + 1u) {
            let bits = glyph_row(character, row);
            for (var column = 0u; column < 5u; column = column + 1u) {
                let mask = 1u << (4u - column);
                if (bits & mask) != 0u {
                    codes = fill_rect(
                        codes,
                        clip,
                        px,
                        py,
                        origin_x + column,
                        y + row,
                        1u,
                        1u,
                        white,
                    );
                }
            }
        }
    }
    return codes;
}

fn draw_tally(
    codes_input: vec4<u32>,
    clip: vec4<u32>,
    px: u32,
    py: u32,
    tally: u32,
) -> vec4<u32> {
    if tally == 0u {
        return codes_input;
    }
    var color = vec4<u32>(0u, 255u, 0u, 255u);
    if tally == 1u {
        color = vec4<u32>(255u, 0u, 0u, 255u);
    }
    var thickness = 1u;
    if clip.z >= 4u && clip.w >= 4u {
        thickness = 2u;
    }
    let right = clip.x + clip.z;
    let bottom = clip.y + clip.w;
    var codes = fill_rect(
        codes_input,
        clip,
        px,
        py,
        clip.x,
        clip.y,
        clip.z,
        min_u32(thickness, clip.w),
        color,
    );
    codes = fill_rect(
        codes,
        clip,
        px,
        py,
        clip.x,
        bottom - thickness,
        clip.z,
        min_u32(thickness, clip.w),
        color,
    );
    codes = fill_rect(
        codes,
        clip,
        px,
        py,
        clip.x,
        clip.y,
        min_u32(thickness, clip.z),
        clip.w,
        color,
    );
    return fill_rect(
        codes,
        clip,
        px,
        py,
        right - thickness,
        clip.y,
        min_u32(thickness, clip.z),
        clip.w,
        color,
    );
}

fn draw_meter(
    codes_input: vec4<u32>,
    cell: vec4<u32>,
    clip: vec4<u32>,
    px: u32,
    py: u32,
    left_level: u32,
    right_level: u32,
) -> vec4<u32> {
    if cell.w <= 8u || cell.z < 12u {
        return codes_input;
    }
    let available = min_u32(cell.w - 8u, 48u);
    if available < 4u {
        return codes_input;
    }
    let top = cell.y + 4u;
    let bars_x = cell.x + cell.z - 11u;
    let bottom_margin = cell.y + cell.w - 4u;
    let bottom = min_u32(bottom_margin, top + available);
    if bottom < top + 4u {
        return codes_input;
    }
    let height = bottom - top;
    var codes = codes_input;
    let background = vec4<u32>(0u, 0u, 0u, 160u);
    for (var channel = 0u; channel < 2u; channel = channel + 1u) {
        var level = left_level;
        if channel == 1u {
            level = right_level;
        }
        let x = bars_x + channel * 4u;
        codes = fill_rect(codes, clip, px, py, x, top, 3u, height, background);
        let filled = min_u32(level * height / 255u, height);
        for (var row = 0u; row < filled; row = row + 1u) {
            let y = bottom - (row + 1u);
            var color = vec4<u32>(240u, 40u, 40u, 255u);
            if row * 100u < height * 70u {
                color = vec4<u32>(0u, 220u, 0u, 255u);
            } else if row * 100u < height * 88u {
                color = vec4<u32>(240u, 200u, 0u, 255u);
            }
            codes = fill_rect(codes, clip, px, py, x, y, 3u, 1u, color);
        }
    }
    return codes;
}

@fragment
fn overlay_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<u32>(position.xy);
    let px = pixel.x;
    let py = pixel.y;
    let base = textureLoad(base_texture, vec2<i32>(i32(px), i32(py)), 0);
    let decoded = decode_working(base);
    var codes = vec4<u32>(u32(decoded.x), u32(decoded.y), u32(decoded.z), u32(decoded.w));
    let flags = overlay.header.z;
    let cell_count = min_u32(overlay.header.w, 16u);

    var cell_index = 16u;
    for (var index = 0u; index < cell_count; index = index + 1u) {
        let rect = cell_word(index, 0u);
        if in_rect(rect, px, py) {
            cell_index = index;
            break;
        }
    }
    if cell_index < 16u {
        let rect = cell_word(cell_index, 0u);
        let cell_flags = cell_word(cell_index, 1u);
        let extra = cell_word(cell_index, 2u);
        let clip = rect;
        if (flags & 1u) != 0u && cell_flags.x != 0u {
            var label_x = rect.x;
            if rect.z > 8u {
                label_x = rect.x + 4u;
            }
            var label_y = rect.y;
            if rect.w > 8u {
                label_y = rect.y + 4u;
            }
            codes = draw_text(
                codes,
                clip,
                px,
                py,
                label_x,
                label_y,
                cell_flags.x,
                cell_index,
                false,
            );
        }
        if (flags & 8u) != 0u && extra.x != 0u {
            codes = draw_meter(
                codes,
                rect,
                clip,
                px,
                py,
                cell_flags.z,
                cell_flags.w,
            );
        }
        if (flags & 2u) != 0u {
            codes = draw_tally(codes, clip, px, py, cell_flags.y);
        }
    }
    if (flags & 4u) != 0u {
        let clock_len = overlay.clock_info.x;
        if clock_len != 0u {
            let width = clock_len * 6u - 1u;
            var clock_x = 0u;
            if overlay.header.x >= width + 8u {
                clock_x = overlay.header.x - width - 8u;
            }
            var clock_y = 0u;
            if overlay.header.y > 8u {
                clock_y = 4u;
            }
            let canvas = vec4<u32>(0u, 0u, overlay.header.x, overlay.header.y);
            codes = draw_text(
                codes,
                canvas,
                px,
                py,
                clock_x,
                clock_y,
                clock_len,
                0u,
                true,
            );
        }
    }
    return encode_working(vec4<i32>(i32(codes.x), i32(codes.y), i32(codes.z), i32(codes.w)));
}
";

/// GPU rasterizer for one multiview's labels, tally, clock, and meters.
pub struct NativeMultiviewOverlayRenderer {
    pipeline: NativeFullscreenPipeline,
}

impl NativeMultiviewOverlayRenderer {
    /// Compiles the overlay pipeline on `context`.
    ///
    /// # Errors
    ///
    /// Returns a shader or pipeline validation failure.
    pub async fn new(context: &NativeContext) -> Result<Self, NativeCompositionError> {
        let shader = format!("{WORKING_CODES_WGSL}{OVERLAY_FRAGMENT_SHADER}");
        let pipeline = context
            .create_fullscreen_pipeline_with_options(
                ShaderDescriptor::new(
                    "fm-compositor native multiview overlay",
                    ShaderStage::Fragment,
                    ShaderLanguage::Wgsl,
                    "overlay_fragment",
                    ShaderSource::Text(shader),
                ),
                NativeFullscreenPipelineOptions {
                    target_format: TextureFormat::Rgba16Float,
                    blend: NativeFullscreenBlend::Replace,
                    uniform_size: OVERLAY_UNIFORM_BYTES,
                    source_extent_policy: NativeSourceExtentPolicy::MatchTarget,
                },
            )
            .await?;
        Ok(Self { pipeline })
    }

    /// Draws `overlays` over `base` and returns the newly composed
    /// GPU-resident texture.
    ///
    /// `cells` and `sources` are parallel slices in cell order, using the
    /// exact [`crate::plan_multiview_view`] geometry and source identities.
    /// `meter_sources` are the definition's chosen audio-meter cell sources.
    ///
    /// # Errors
    ///
    /// Returns a validation error for mismatched or out-of-bounds cells, or a
    /// mapped GPU allocation, submission, or validation failure.
    #[allow(clippy::too_many_arguments)] // context, base, cells, sources, flags, meters, state
    pub async fn render(
        &self,
        context: &NativeContext,
        base: &NativeTexture,
        cells: &[GridCell],
        sources: &[MultiviewSource],
        overlays: MultiviewOverlays,
        meter_sources: &[MultiviewSource],
        state: &MultiviewOverlayState,
    ) -> Result<NativeTexture, NativeCompositionError> {
        if cells.len() != sources.len() || cells.len() > MAX_MULTIVIEW_CELLS {
            return Err(NativeCompositionError::InvalidOverlayCells {
                cells: cells.len(),
                sources: sources.len(),
                maximum: MAX_MULTIVIEW_CELLS,
            });
        }
        let width = base.width();
        let height = base.height();
        for (index, cell) in cells.iter().enumerate() {
            let fits = cell.width > 0
                && cell.height > 0
                && cell
                    .x
                    .checked_add(cell.width)
                    .is_some_and(|right| right <= width)
                && cell
                    .y
                    .checked_add(cell.height)
                    .is_some_and(|bottom| bottom <= height);
            if !fits {
                return Err(NativeCompositionError::OverlayCellOutOfBounds { cell: index });
            }
        }
        let target = context
            .create_rgba16_float_render_target(width, height)
            .await?;
        let uniform = overlay_uniform(
            width,
            height,
            overlays,
            cells,
            sources,
            meter_sources,
            state,
        );
        context
            .submit_fullscreen(&self.pipeline, base, base, &target, &uniform)
            .await?;
        Ok(target)
    }
}

/// Packed glyph rows for ASCII characters 0..128, two words per glyph.
static GLYPH_WORDS: LazyLock<[u32; 256]> = LazyLock::new(|| {
    let mut words = [0_u32; 256];
    for code in 0_u32..128 {
        let character = char::from_u32(code).unwrap_or('?');
        let rows = crate::multiview_overlay::glyph(character);
        let mut low = 0_u32;
        for (row, bits) in rows.iter().take(6).enumerate() {
            low |= u32::from(*bits) << (row * 5);
        }
        words[code as usize * 2] = low;
        words[code as usize * 2 + 1] = u32::from(rows[6]) & 0x1F;
    }
    words
});

fn glyph_code(character: char) -> u32 {
    if character.is_ascii() {
        u32::from(character as u8)
    } else {
        u32::from(b'?')
    }
}

fn tally_code(tally: MultiviewTally) -> u32 {
    match tally {
        MultiviewTally::Off => 0,
        MultiviewTally::Program => 1,
        MultiviewTally::Preview => 2,
    }
}

#[allow(clippy::too_many_arguments)]
fn overlay_uniform(
    width: u32,
    height: u32,
    overlays: MultiviewOverlays,
    cells: &[GridCell],
    sources: &[MultiviewSource],
    meter_sources: &[MultiviewSource],
    state: &MultiviewOverlayState,
) -> Vec<u8> {
    let mut words = vec![0_u32; OVERLAY_UNIFORM_WORDS];
    let flags = (if overlays.labels { FLAG_LABELS } else { 0 })
        | (if overlays.tally { FLAG_TALLY } else { 0 })
        | (if overlays.clocks { FLAG_CLOCKS } else { 0 })
        | (if overlays.meters { FLAG_METERS } else { 0 });
    let cell_count = u32::try_from(cells.len()).unwrap_or(0);
    words[0..4].copy_from_slice(&[width, height, flags, cell_count]);
    let clock_codes = if overlays.clocks {
        state
            .clock
            .as_deref()
            .filter(|clock| !clock.is_empty())
            .map(|clock| {
                clock
                    .chars()
                    .take(crate::MAX_MULTIVIEW_CLOCK_CHARS)
                    .map(glyph_code)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    words[4] = u32::try_from(clock_codes.len()).unwrap_or(0);
    for (index, code) in clock_codes.iter().enumerate() {
        words[8 + index] = *code;
    }
    words[40..296].copy_from_slice(&*GLYPH_WORDS);
    for (index, cell) in cells.iter().enumerate() {
        let source = &sources[index];
        let base = CELLS_START + index * CELL_WORDS;
        words[base..base + 4].copy_from_slice(&[cell.x, cell.y, cell.width, cell.height]);
        let label = if overlays.labels {
            crate::multiview_overlay::overlay_label(state, *source)
        } else {
            None
        };
        let label_codes = label
            .as_deref()
            .map(|label| {
                label
                    .chars()
                    .take(crate::MAX_MULTIVIEW_LABEL_CHARS)
                    .map(glyph_code)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let tally = if overlays.tally {
            tally_code(state.tally.get(source).copied().unwrap_or_default())
        } else {
            0
        };
        let meter = state
            .meters
            .get(source)
            .copied()
            .unwrap_or(MultiviewAudioMeter::SILENT);
        let meter_enabled = u32::from(overlays.meters && meter_sources.contains(source));
        words[base + 4..base + 8].copy_from_slice(&[
            u32::try_from(label_codes.len()).unwrap_or(0),
            tally,
            u32::from(meter.left),
            u32::from(meter.right),
        ]);
        words[base + 8] = meter_enabled;
        for (char_index, code) in label_codes.iter().enumerate() {
            words[base + 12 + char_index] = *code;
        }
    }
    words
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<u8>>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_has_the_shader_layout_size() {
        assert_eq!(OVERLAY_UNIFORM_WORDS * 4, OVERLAY_UNIFORM_BYTES);
        assert_eq!(OVERLAY_UNIFORM_BYTES, 6048);
        assert_eq!(GLYPH_WORDS.len(), 256);
    }
}
