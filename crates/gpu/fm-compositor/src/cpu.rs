use core::fmt;

use fm_frame::{
    CpuVideoFrame, CpuVideoPayload, CpuVideoPlane, MediaTiming, PixelFormat, VideoDimensions,
    VideoPayloadError,
};
use fm_grade::CompiledGrade;
use fm_video::{
    CompositeError, CropError, FrameError, ImageFrame, Layer, Rgba8, Transform, TransformError,
    compose_layers, crop, draw_inset_rect_border, premultiply_alpha, transform_nearest,
};

use crate::keying::{LightWrap, apply_layer_keying, apply_light_wrap};
use crate::rotate::Tilt;
use crate::{
    AlphaMode, CompositionPlan, Effect, Key, RectMask, ReferenceEffect, ReferenceEffectError,
    SourceId, apply_reference_effect,
};

#[derive(Clone, Copy, Debug)]
pub struct CpuSourceFrame<'a> {
    pub source: SourceId,
    pub frame: &'a ImageFrame,
}

impl<'a> CpuSourceFrame<'a> {
    #[must_use]
    pub const fn new(source: SourceId, frame: &'a ImageFrame) -> Self {
        Self { source, frame }
    }
}

#[derive(Debug)]
pub enum CpuExecutionError {
    MissingSource(SourceId),
    DuplicateSource(SourceId),
    UnsupportedEffect {
        layer: usize,
        effect: usize,
        name: String,
    },
    InvalidEffect {
        layer: usize,
        effect: usize,
        name: String,
        reason: String,
    },
    UnsupportedPixelFormat(PixelFormat),
    MissingPlane,
    Crop(CropError),
    Transform(TransformError),
    Composite(CompositeError),
    Frame(FrameError),
    VideoPayload(VideoPayloadError),
    Color(fm_color::ColorError),
    KeyFillDimensionMismatch {
        layer: usize,
        fill_width: u32,
        fill_height: u32,
        key_width: u32,
        key_height: u32,
    },
}

impl fmt::Display for CpuExecutionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSource(source) => write!(formatter, "source {} is missing", source.0),
            Self::DuplicateSource(source) => {
                write!(formatter, "source {} was supplied more than once", source.0)
            }
            Self::UnsupportedEffect {
                layer,
                effect,
                name,
            } => write!(
                formatter,
                "layer {layer} effect {effect} ({name}) is unsupported by the CPU reference backend"
            ),
            Self::InvalidEffect {
                layer,
                effect,
                name,
                reason,
            } => write!(
                formatter,
                "layer {layer} effect {effect} ({name}) has invalid parameters: {reason}"
            ),
            Self::UnsupportedPixelFormat(format) => {
                write!(
                    formatter,
                    "CPU reference input format {format:?} is unsupported"
                )
            }
            Self::MissingPlane => formatter.write_str("CPU video payload has no packed plane"),
            Self::Crop(error) => error.fmt(formatter),
            Self::Transform(error) => error.fmt(formatter),
            Self::Composite(error) => error.fmt(formatter),
            Self::Frame(error) => error.fmt(formatter),
            Self::VideoPayload(error) => error.fmt(formatter),
            Self::Color(error) => error.fmt(formatter),
            Self::KeyFillDimensionMismatch {
                layer,
                fill_width,
                fill_height,
                key_width,
                key_height,
            } => write!(
                formatter,
                "layer {layer} key source is {key_width}x{key_height} but its fill is {fill_width}x{fill_height}"
            ),
        }
    }
}

impl std::error::Error for CpuExecutionError {}

impl From<CropError> for CpuExecutionError {
    fn from(value: CropError) -> Self {
        Self::Crop(value)
    }
}

impl From<TransformError> for CpuExecutionError {
    fn from(value: TransformError) -> Self {
        Self::Transform(value)
    }
}

impl From<CompositeError> for CpuExecutionError {
    fn from(value: CompositeError) -> Self {
        Self::Composite(value)
    }
}

impl From<FrameError> for CpuExecutionError {
    fn from(value: FrameError) -> Self {
        Self::Frame(value)
    }
}

impl From<VideoPayloadError> for CpuExecutionError {
    fn from(value: VideoPayloadError) -> Self {
        Self::VideoPayload(value)
    }
}

impl From<fm_color::ColorError> for CpuExecutionError {
    fn from(value: fm_color::ColorError) -> Self {
        Self::Color(value)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CpuColorSourceFrame<'a> {
    pub source: SourceId,
    pub frame: &'a ImageFrame,
    pub pipeline: fm_color::ColorPipeline<'a>,
}

impl<'a> CpuColorSourceFrame<'a> {
    #[must_use]
    pub const fn new(
        source: SourceId,
        frame: &'a ImageFrame,
        pipeline: fm_color::ColorPipeline<'a>,
    ) -> Self {
        Self {
            source,
            frame,
            pipeline,
        }
    }
}

/// Executes a compiled plan using deterministic RGBA8 reference operations.
///
/// Source frames use the alpha representation declared by each layer. Missing
/// and duplicate source bindings fail instead of selecting a frame implicitly.
///
/// # Errors
/// Returns a typed source, effect, layout, crop, transform, or composition error.
pub fn execute_cpu(
    plan: &CompositionPlan,
    sources: &[CpuSourceFrame<'_>],
) -> Result<ImageFrame, CpuExecutionError> {
    validate_unique_sources(sources)?;
    let mut rendered = Vec::with_capacity(plan.layers().len());
    for (plan_index, layer) in plan.layers().iter().enumerate() {
        let source = find_source(sources, layer.source())?;
        let mut frame = if let Some(rect) = layer.crop() {
            crop(source, rect)?
        } else {
            source.clone()
        };
        frame = if layer.key_fill().is_some() || layer.key_refinement().is_some() {
            let key_frame = match layer.key_fill() {
                Some(fill) => {
                    let key_source = find_source(sources, fill.key_source)?;
                    if key_source.width() != source.width()
                        || key_source.height() != source.height()
                    {
                        return Err(CpuExecutionError::KeyFillDimensionMismatch {
                            layer: plan_index,
                            fill_width: source.width(),
                            fill_height: source.height(),
                            key_width: key_source.width(),
                            key_height: key_source.height(),
                        });
                    }
                    Some(if let Some(rect) = layer.crop() {
                        crop(key_source, rect)?
                    } else {
                        key_source.clone()
                    })
                }
                None => None,
            };
            apply_layer_keying(
                &frame,
                key_frame.as_ref().zip(layer.key_fill()),
                layer.key(),
                layer.key_refinement().unwrap_or_default(),
                layer.mask(),
                layer.alpha_mode(),
            )?
        } else {
            apply_key_and_mask(&frame, layer.key(), layer.mask(), layer.alpha_mode())?
        };
        // Color effects and grades are defined on straight color and never
        // touch alpha; run on premultiplied bytes they could lift a channel
        // above its alpha and the layer would be rejected as not
        // premultiplied.
        let graded = layer.active_grades().next().is_some();
        let straighten = layer.alpha_mode() == AlphaMode::Premultiplied
            && (graded
                || layer.effects().iter().any(|effect| {
                    !(effect.name() == "passthrough" && effect.parameters().is_empty())
                }));
        if straighten {
            frame = unpremultiply_alpha(&frame)?;
        }
        for (effect_index, effect) in layer.effects().iter().enumerate() {
            frame = apply_effect(plan_index, effect_index, effect, &frame)?;
        }
        for grade in layer.active_grades() {
            frame = apply_grade(&frame, grade)?;
        }
        if layer.alpha_mode() == AlphaMode::Straight || straighten {
            frame = premultiply_alpha(&frame)?;
        }
        rendered.push(place_layer(&frame, layer, plan)?);
    }

    let output = if plan
        .layers()
        .iter()
        .any(|layer| light_wrap(layer).is_some())
    {
        compose_with_light_wrap(plan, &rendered)?
    } else {
        let layers = rendered
            .iter()
            .zip(plan.layers())
            .map(|(frame, description)| {
                Layer::new(frame, 0, 0, description.z(), description.opacity())
            })
            .collect::<Vec<_>>();
        compose_layers(plan.width(), plan.height(), plan.background(), &layers)?
    };
    draw_safe_areas(output, plan)
}

fn light_wrap(layer: &crate::PlanLayer) -> Option<LightWrap> {
    layer
        .key_refinement()
        .and_then(|refinement| refinement.light_wrap)
}

/// Composes `rendered` (placed, premultiplied, in plan order, which is
/// z order) when some layer light-wraps: everything beneath a wrapping
/// layer is composed first, the layer's edges take that background's light
/// ([`LightWrap`]), and it is composited over it.
fn compose_with_light_wrap(
    plan: &CompositionPlan,
    rendered: &[ImageFrame],
) -> Result<ImageFrame, CpuExecutionError> {
    let (width, height) = (plan.width(), plan.height());
    let transparent = Rgba8::new(0, 0, 0, 0);
    let flush = |composed: ImageFrame,
                 pending: &[(&ImageFrame, u8)]|
     -> Result<ImageFrame, CpuExecutionError> {
        if pending.is_empty() {
            return Ok(composed);
        }
        let mut layers = Vec::with_capacity(pending.len() + 1);
        layers.push(Layer::new(&composed, 0, 0, 0, u8::MAX));
        for (index, (frame, opacity)) in pending.iter().enumerate() {
            let z = i32::try_from(index + 1).unwrap_or(i32::MAX);
            layers.push(Layer::new(frame, 0, 0, z, *opacity));
        }
        Ok(compose_layers(width, height, transparent, &layers)?)
    };
    let mut composed = compose_layers(width, height, plan.background(), &[])?;
    let mut pending: Vec<(&ImageFrame, u8)> = Vec::new();
    for (frame, layer) in rendered.iter().zip(plan.layers()) {
        let Some(wrap) = light_wrap(layer) else {
            pending.push((frame, layer.opacity()));
            continue;
        };
        composed = flush(composed, &pending)?;
        pending.clear();
        let wrapped = apply_light_wrap(frame, &composed, wrap)?;
        composed = flush(composed, &[(&wrapped, layer.opacity())])?;
    }
    flush(composed, &pending)
}

/// Places one prepared layer `frame` on the output grid: transformed (and
/// tilted, drawn untilted into a footprint-sized buffer and then turned)
/// with its inset border.
fn place_layer(
    frame: &ImageFrame,
    layer: &crate::PlanLayer,
    plan: &CompositionPlan,
) -> Result<ImageFrame, CpuExecutionError> {
    let transform = layer.transform();
    let border = fm_video::Rgba8::new(255, 255, 255, 255);
    let (border_width, border_height) = crate::rotate::footprint(transform);
    if let Some(tilt) = Tilt::new(transform, layer.rotation_millidegrees()) {
        let at_origin = Transform {
            translation_x: 0,
            translation_y: 0,
            ..transform
        };
        let footprint = transform_nearest(frame, border_width, border_height, at_origin)?;
        let footprint = draw_inset_rect_border(
            &footprint,
            0,
            0,
            border_width,
            border_height,
            layer.inset_border_width(),
            border,
        )?;
        return Ok(tilt.draw(&footprint, plan.width(), plan.height())?);
    }
    let transformed = transform_nearest(frame, plan.width(), plan.height(), transform)?;
    Ok(draw_inset_rect_border(
        &transformed,
        transform.translation_x,
        transform.translation_y,
        border_width,
        border_height,
        layer.inset_border_width(),
        border,
    )?)
}

/// Normalizes source colors through `fm-color` before reference composition.
///
/// The pipeline's output alpha mode must agree with the corresponding scene
/// layer's alpha mode. This seam keeps color policy out of the backend-neutral
/// plan while providing the canonical color implementation to CPU callers.
///
/// # Errors
/// Returns a typed color conversion or composition error.
pub fn execute_cpu_with_color(
    plan: &CompositionPlan,
    sources: &[CpuColorSourceFrame<'_>],
) -> Result<ImageFrame, CpuExecutionError> {
    let converted = sources
        .iter()
        .map(|source| {
            Ok((
                source.source,
                source.pipeline.convert_image(source.frame)?.image,
            ))
        })
        .collect::<Result<Vec<_>, CpuExecutionError>>()?;
    let bindings = converted
        .iter()
        .map(|(source, frame)| CpuSourceFrame::new(*source, frame))
        .collect::<Vec<_>>();
    execute_cpu(plan, &bindings)
}

/// Executes a plan against portable timed CPU frames and returns RGBA8 while
/// preserving caller-selected output timing.
///
/// # Errors
/// Returns a typed error for unsupported input formats or any composition failure.
pub fn execute_cpu_frame(
    plan: &CompositionPlan,
    sources: &[(SourceId, &CpuVideoFrame)],
    output_timing: MediaTiming,
) -> Result<CpuVideoFrame, CpuExecutionError> {
    let images = sources
        .iter()
        .map(|(source, frame)| Ok((*source, image_from_cpu_frame(frame)?)))
        .collect::<Result<Vec<_>, CpuExecutionError>>()?;
    let bindings = images
        .iter()
        .map(|(source, frame)| CpuSourceFrame::new(*source, frame))
        .collect::<Vec<_>>();
    let output = execute_cpu(plan, &bindings)?;
    video_frame_from_image(&output, output_timing)
}

/// Wraps a composed RGBA8 image as a portable frame with caller timing.
pub(crate) fn video_frame_from_image(
    output: &ImageFrame,
    output_timing: MediaTiming,
) -> Result<CpuVideoFrame, CpuExecutionError> {
    let dimensions = VideoDimensions::new(output.width(), output.height())
        .ok_or(CpuExecutionError::Frame(FrameError::LayoutOverflow))?;
    let plane = CpuVideoPlane::new(output.stride(), output.pixels().to_vec())?;
    let payload = CpuVideoPayload::new(PixelFormat::Rgba8, dimensions, vec![plane])?;
    Ok(CpuVideoFrame::new(output_timing, payload))
}

/// Copies a portable packed RGBA8/BGRA8 frame into the reference image type.
///
/// # Errors
/// Returns an error for unsupported formats or malformed packed data.
pub fn image_from_cpu_frame(frame: &CpuVideoFrame) -> Result<ImageFrame, CpuExecutionError> {
    let payload = frame.payload();
    let plane = payload.plane(0).ok_or(CpuExecutionError::MissingPlane)?;
    let dimensions = payload.dimensions();
    let format = payload.format();
    if format != PixelFormat::Rgba8 && format != PixelFormat::Bgra8 {
        return Err(CpuExecutionError::UnsupportedPixelFormat(format));
    }
    if format == PixelFormat::Rgba8 {
        return Ok(ImageFrame::new(
            dimensions.width(),
            dimensions.height(),
            plane.stride(),
            plane.bytes().to_vec(),
        )?);
    }

    let mut bytes = plane.bytes().to_vec();
    for y in 0..usize::try_from(dimensions.height()).map_err(|_| FrameError::LayoutOverflow)? {
        let row = y
            .checked_mul(plane.stride())
            .ok_or(FrameError::LayoutOverflow)?;
        for x in 0..usize::try_from(dimensions.width()).map_err(|_| FrameError::LayoutOverflow)? {
            let offset = row
                .checked_add(x.checked_mul(4).ok_or(FrameError::LayoutOverflow)?)
                .ok_or(FrameError::LayoutOverflow)?;
            bytes.swap(offset, offset + 2);
        }
    }
    Ok(ImageFrame::new(
        dimensions.width(),
        dimensions.height(),
        plane.stride(),
        bytes,
    )?)
}

/// Colour-grades straight-alpha RGBA8 with a compiled grade.
///
/// Each pixel's RGB is graded as straight 8-bit colour (see `fm_grade` for
/// the evaluation contract); alpha is copied unchanged. An identity grade
/// returns an exact copy of the source, including its stride; otherwise the
/// output is tightly packed.
///
/// # Errors
/// Returns a [`FrameError`] if the source layout is inconsistent.
pub fn apply_grade(source: &ImageFrame, grade: &CompiledGrade) -> Result<ImageFrame, FrameError> {
    if grade.is_identity() {
        return Ok(source.clone());
    }
    let row_bytes = usize::try_from(source.width())
        .ok()
        .and_then(|width| width.checked_mul(4))
        .ok_or(FrameError::LayoutOverflow)?;
    let height = usize::try_from(source.height()).map_err(|_| FrameError::LayoutOverflow)?;
    let mut bytes = Vec::with_capacity(
        row_bytes
            .checked_mul(height)
            .ok_or(FrameError::LayoutOverflow)?,
    );
    for row in source.pixels().chunks(source.stride()).take(height) {
        let start = bytes.len();
        bytes.extend_from_slice(row.get(..row_bytes).ok_or(FrameError::LayoutOverflow)?);
        grade.apply_rgba8_in_place(&mut bytes[start..]);
    }
    ImageFrame::new(source.width(), source.height(), row_bytes, bytes)
}

fn validate_unique_sources(sources: &[CpuSourceFrame<'_>]) -> Result<(), CpuExecutionError> {
    for (index, source) in sources.iter().enumerate() {
        if sources[..index]
            .iter()
            .any(|candidate| candidate.source == source.source)
        {
            return Err(CpuExecutionError::DuplicateSource(source.source));
        }
    }
    Ok(())
}

fn apply_effect(
    layer: usize,
    effect_index: usize,
    effect: &Effect,
    frame: &ImageFrame,
) -> Result<ImageFrame, CpuExecutionError> {
    if effect.name() == "passthrough" && effect.parameters().is_empty() {
        return Ok(frame.clone());
    }
    match ReferenceEffect::from_descriptor(effect) {
        Ok(reference) => Ok(apply_reference_effect(frame, reference)?),
        Err(ReferenceEffectError::UnknownEffect { .. }) => {
            Err(CpuExecutionError::UnsupportedEffect {
                layer,
                effect: effect_index,
                name: effect.name().to_owned(),
            })
        }
        Err(error) => Err(CpuExecutionError::InvalidEffect {
            layer,
            effect: effect_index,
            name: effect.name().to_owned(),
            reason: error.to_string(),
        }),
    }
}

fn find_source<'a>(
    sources: &[CpuSourceFrame<'a>],
    source: SourceId,
) -> Result<&'a ImageFrame, CpuExecutionError> {
    sources
        .iter()
        .find(|candidate| candidate.source == source)
        .map(|candidate| candidate.frame)
        .ok_or(CpuExecutionError::MissingSource(source))
}

fn apply_key_and_mask(
    source: &ImageFrame,
    key: Option<Key>,
    mask: Option<RectMask>,
    alpha_mode: AlphaMode,
) -> Result<ImageFrame, FrameError> {
    if key.is_none() && mask.is_none() {
        return Ok(source.clone());
    }
    let mut bytes = Vec::with_capacity(source.pixels().len());
    for y in 0..source.height() {
        for x in 0..source.width() {
            let pixel = source.pixel(x, y).ok_or(FrameError::LayoutOverflow)?;
            let key_alpha = key.map_or(u8::MAX, |key| {
                key_factor(straight_key_color(pixel, alpha_mode), key)
            });
            let mask_alpha = mask.map_or(u8::MAX, |mask| mask_factor(x, y, mask));
            let factor = multiply_u8(key_alpha, mask_alpha);
            let mut adjusted = apply_spill(pixel, key, key_alpha);
            match alpha_mode {
                AlphaMode::Straight => adjusted.a = multiply_u8(adjusted.a, factor),
                AlphaMode::Premultiplied => {
                    adjusted.r = multiply_u8(adjusted.r, factor);
                    adjusted.g = multiply_u8(adjusted.g, factor);
                    adjusted.b = multiply_u8(adjusted.b, factor);
                    adjusted.a = multiply_u8(adjusted.a, factor);
                }
            }
            bytes.extend_from_slice(&adjusted.to_bytes());
        }
    }
    ImageFrame::new(
        source.width(),
        source.height(),
        source.width() as usize * 4,
        bytes,
    )
}

/// Inverts `premultiply_alpha` with rounding. For every premultiplied pixel
/// (`channel <= alpha`) premultiplying the result restores the input exactly;
/// a zero-alpha pixel becomes transparent black.
fn unpremultiply_alpha(source: &ImageFrame) -> Result<ImageFrame, FrameError> {
    let unpremultiply = unpremultiply_channel;
    let mut bytes = Vec::with_capacity(source.pixels().len());
    for y in 0..source.height() {
        for x in 0..source.width() {
            let pixel = source.pixel(x, y).ok_or(FrameError::LayoutOverflow)?;
            bytes.extend_from_slice(&[
                unpremultiply(pixel.r, pixel.a),
                unpremultiply(pixel.g, pixel.a),
                unpremultiply(pixel.b, pixel.a),
                pixel.a,
            ]);
        }
    }
    ImageFrame::new(
        source.width(),
        source.height(),
        source.width() as usize * 4,
        bytes,
    )
}

/// `round(channel * 255 / alpha)`, saturating; zero alpha yields `0`.
fn unpremultiply_channel(channel: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        return 0;
    }
    let value = (u16::from(channel) * 255 + u16::from(alpha) / 2) / u16::from(alpha);
    u8::try_from(value).unwrap_or(u8::MAX)
}

/// The straight colour a chroma or luma key decision is made on.
///
/// Keys are defined on straight colour: for premultiplied layers the RGB is
/// un-premultiplied first (same rounding as the effect path), so a
/// semi-transparent pixel is keyed on its true colour rather than a darkened
/// one. A fully transparent premultiplied pixel reads as black; its alpha is
/// already zero, so the key result cannot change its output. Spill and
/// despill stay on the stored bytes: both are linear per pixel and only ever
/// move a channel toward another channel, so premultiplied input stays
/// premultiplied.
pub(crate) fn straight_key_color(pixel: Rgba8, alpha_mode: AlphaMode) -> Rgba8 {
    match alpha_mode {
        AlphaMode::Straight => pixel,
        AlphaMode::Premultiplied => Rgba8::new(
            unpremultiply_channel(pixel.r, pixel.a),
            unpremultiply_channel(pixel.g, pixel.a),
            unpremultiply_channel(pixel.b, pixel.a),
            pixel.a,
        ),
    }
}

pub(crate) fn key_factor(pixel: Rgba8, key: Key) -> u8 {
    match key {
        Key::Chroma(parameters) => {
            let distance = crate::keying::chroma_distance(pixel, parameters.color);
            ramp(distance, parameters.tolerance, parameters.softness)
        }
        Key::Luma(parameters) => {
            let luma = u8::try_from(
                (u32::from(pixel.r) * 54
                    + u32::from(pixel.g) * 183
                    + u32::from(pixel.b) * 19
                    + 128)
                    / 256,
            )
            .unwrap_or(u8::MAX);
            let mut factor = ramp(luma, parameters.threshold, parameters.softness);
            if parameters.high < u8::MAX {
                factor = factor.min(upper_ramp(luma, parameters.high, parameters.softness));
            }
            if parameters.invert {
                u8::MAX - factor
            } else {
                factor
            }
        }
    }
}

fn ramp(value: u8, threshold: u8, softness: u8) -> u8 {
    if value <= threshold {
        return 0;
    }
    if softness == 0 {
        return u8::MAX;
    }
    let distance = value - threshold;
    if distance >= softness {
        u8::MAX
    } else {
        u8::try_from((u16::from(distance) * 255 + u16::from(softness) / 2) / u16::from(softness))
            .unwrap_or(u8::MAX)
    }
}

/// The mirrored ramp of a luma key's upper bound: `0` while
/// `value >= high`, rising to `255` over `softness` codes below it.
fn upper_ramp(value: u8, high: u8, softness: u8) -> u8 {
    if value >= high {
        return 0;
    }
    if softness == 0 {
        return u8::MAX;
    }
    let distance = high - value;
    if distance >= softness {
        u8::MAX
    } else {
        u8::try_from((u16::from(distance) * 255 + u16::from(softness) / 2) / u16::from(softness))
            .unwrap_or(u8::MAX)
    }
}

pub(crate) fn mask_factor(x: u32, y: u32, mask: RectMask) -> u8 {
    let inside = x >= mask.x
        && y >= mask.y
        && x < mask.x.saturating_add(mask.width)
        && y < mask.y.saturating_add(mask.height);
    if inside == mask.invert { 0 } else { u8::MAX }
}

pub(crate) fn apply_spill(pixel: Rgba8, key: Option<Key>, key_alpha: u8) -> Rgba8 {
    let Some(Key::Chroma(parameters)) = key else {
        return pixel;
    };
    if parameters.spill == 0 || key_alpha == u8::MAX {
        return pixel;
    }
    let amount = multiply_u8(parameters.spill, u8::MAX - key_alpha);
    let mut output = pixel;
    if parameters.color.g >= parameters.color.r && parameters.color.g >= parameters.color.b {
        let neutral = output.r.max(output.b);
        output.g = interpolate(output.g, neutral, amount);
    } else if parameters.color.b >= parameters.color.r {
        let neutral = output.r.max(output.g);
        output.b = interpolate(output.b, neutral, amount);
    } else {
        let neutral = output.g.max(output.b);
        output.r = interpolate(output.r, neutral, amount);
    }
    output
}

fn interpolate(from: u8, to: u8, amount: u8) -> u8 {
    let inverse = u16::from(u8::MAX - amount);
    let value = u16::from(from) * inverse + u16::from(to) * u16::from(amount) + 127;
    u8::try_from(value / 255).unwrap_or(u8::MAX)
}

pub(crate) fn multiply_u8(left: u8, right: u8) -> u8 {
    let product = u16::from(left) * u16::from(right) + 127;
    u8::try_from(product / 255).unwrap_or(u8::MAX)
}

fn draw_safe_areas(
    output: ImageFrame,
    plan: &CompositionPlan,
) -> Result<ImageFrame, CpuExecutionError> {
    draw_guide_outlines(output, plan.safe_areas())
}

/// Draws one-pixel guide outlines onto a copy of `output`; an empty slice
/// returns it unchanged.
pub(crate) fn draw_guide_outlines(
    output: ImageFrame,
    guides: &[crate::SafeAreaGuide],
) -> Result<ImageFrame, CpuExecutionError> {
    if guides.is_empty() {
        return Ok(output);
    }
    let mut bytes = output.pixels().to_vec();
    for guide in guides {
        let right = guide.x + guide.width - 1;
        let bottom = guide.y + guide.height - 1;
        for x in guide.x..=right {
            set_packed_pixel(&mut bytes, output.stride(), x, guide.y, guide.color)?;
            set_packed_pixel(&mut bytes, output.stride(), x, bottom, guide.color)?;
        }
        for y in guide.y..=bottom {
            set_packed_pixel(&mut bytes, output.stride(), guide.x, y, guide.color)?;
            set_packed_pixel(&mut bytes, output.stride(), right, y, guide.color)?;
        }
    }
    Ok(ImageFrame::new(
        output.width(),
        output.height(),
        output.stride(),
        bytes,
    )?)
}

fn set_packed_pixel(
    bytes: &mut [u8],
    stride: usize,
    x: u32,
    y: u32,
    pixel: Rgba8,
) -> Result<(), FrameError> {
    let offset = usize::try_from(y)
        .ok()
        .and_then(|row| row.checked_mul(stride))
        .and_then(|row| {
            usize::try_from(x)
                .ok()
                .and_then(|column| column.checked_mul(4))
                .and_then(|column| row.checked_add(column))
        })
        .ok_or(FrameError::LayoutOverflow)?;
    let destination = bytes
        .get_mut(offset..offset + 4)
        .ok_or(FrameError::LayoutOverflow)?;
    destination.copy_from_slice(&pixel.to_bytes());
    Ok(())
}
