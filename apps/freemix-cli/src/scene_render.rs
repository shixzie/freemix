use core::fmt;
use std::collections::BTreeMap;

use fm_compositor::{
    CompositionPlan, CpuExecutionError, CpuSourceFrame, Effect, FlattenLimits, OutputTarget,
    PlanError, RectMask, Rotation, Scene, SceneError, SourceId, SourceLayer, Transform,
    compile_scene, execute_cpu,
};
use fm_engine::CompiledProjectGrades;
use fm_model::{
    Input, InputKind, MixFeedHistory, MixSelection, Project, RenderSource, ResolveError,
    SimulatedVideo, SourceRef, SourceResolver,
};
use fm_types::{InputId, SceneId};
use fm_video::{CropError, CropRect, FrameError, ImageFrame, Rgba8, scale_nearest, solid_color};

const MAX_NESTED_SCENE_DEPTH: usize = FlattenLimits::DEFAULT_MAX_DEPTH;
const MAX_NESTED_SCENES: usize = FlattenLimits::DEFAULT_MAX_SCENES;

#[derive(Debug)]
pub(crate) enum SceneRenderError {
    UnknownScene(SceneId),
    UnknownInput(InputId),
    Resolve(ResolveError),
    AliasCropComposition {
        layer: usize,
    },
    UnsupportedInput {
        input: InputId,
    },
    Frame(FrameError),
    Crop(CropError),
    CropBoundsOverflow {
        layer: usize,
    },
    CropOutOfBounds {
        layer: usize,
        width: u32,
        height: u32,
    },
    MaskBoundsOverflow {
        layer: usize,
    },
    MaskOutOfBounds {
        layer: usize,
        width: u32,
        height: u32,
    },
    Scene(SceneError),
    Plan(PlanError),
    Source(fm_sim::RenderError),
    Cpu(CpuExecutionError),
    Scale(FrameError),
    NestedSceneDepth {
        scene: SceneId,
    },
    NestedSceneCycle {
        scene: SceneId,
    },
    NestedSceneCount {
        scene: SceneId,
    },
}

impl fmt::Display for SceneRenderError {
    #[allow(clippy::match_same_arms)] // distinct error types share one Display
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownScene(scene) => write!(formatter, "scene {scene} does not exist"),
            Self::UnknownInput(input) => write!(formatter, "input {input} does not exist"),
            Self::Resolve(error) => error.fmt(formatter),
            Self::AliasCropComposition { layer } => write!(
                formatter,
                "layer {layer} cannot combine an alias crop with its own mask, key, or an outside crop"
            ),
            Self::Frame(error) => error.fmt(formatter),
            Self::Crop(error) => error.fmt(formatter),
            Self::UnsupportedInput { input } => {
                write!(
                    formatter,
                    "input {input} is unsupported for scene rendering"
                )
            }
            Self::CropBoundsOverflow { layer } => {
                write!(formatter, "layer {layer} crop bounds overflow")
            }
            Self::CropOutOfBounds {
                layer,
                width,
                height,
            } => write!(
                formatter,
                "layer {layer} crop exceeds source bounds {width}x{height}"
            ),
            Self::MaskBoundsOverflow { layer } => {
                write!(formatter, "layer {layer} mask bounds overflow")
            }
            Self::MaskOutOfBounds {
                layer,
                width,
                height,
            } => write!(
                formatter,
                "layer {layer} mask exceeds source bounds {width}x{height}"
            ),
            Self::Scene(error) => error.fmt(formatter),
            Self::Plan(error) => error.fmt(formatter),
            Self::Source(error) => error.fmt(formatter),
            Self::Cpu(error) => error.fmt(formatter),
            Self::Scale(error) => error.fmt(formatter),
            Self::NestedSceneDepth { scene } => write!(
                formatter,
                "scene {scene} nests beyond the composition depth limit"
            ),
            Self::NestedSceneCycle { scene } => {
                write!(formatter, "scene {scene} nests inside itself")
            }
            Self::NestedSceneCount { scene } => write!(
                formatter,
                "scene {scene} exceeds the nested scene count limit"
            ),
        }
    }
}

impl std::error::Error for SceneRenderError {}

/// Where one resolved source picture comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SourceFrame {
    Leaf(InputId),
    Scene(SceneId),
    Black,
}

/// How a resolved source is shared in one composition.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SourceKey {
    Input(InputId),
    Scene(SceneId),
}

#[derive(Clone, Copy, Debug)]
struct ResolvedSource {
    key: SourceKey,
    frame: SourceFrame,
    crop: Option<fm_model::CropRect>,
    grade_input: Option<InputId>,
}

#[derive(Clone, Copy, Debug)]
struct SourceSpec {
    frame: SourceFrame,
    crop: Option<fm_model::CropRect>,
}

/// Renders one simulated scene and scales it to `width`x`height`.
///
/// Layer geometry, crops and masks are authored in the project coordinate
/// space, so the scene is composed at the pipeline dimensions, which the
/// caller sets to the project video dimensions. Sources are rendered at that
/// size, crops and masks are checked against it, and the finished frame is
/// resampled to the output with nearest-neighbor sampling. Composing first and
/// scaling once keeps every authored rectangle exact in project pixels; when
/// the output divides the project size evenly (1920x1080 to 640x360, for
/// example) each authored edge lands on an exact output pixel.
///
/// Each layer carries its input's grade and then its own scene layer grade
/// (both applied by the compositor after the layer's effects and before its
/// transform). `shown_by`, the Scene input showing the scene (`None` for a
/// scene rendered by id), fixes the bus selection used to resolve mix-feed
/// layers; the caller grades the composed scene with that input's grade and
/// applies the program grade after mixing, before the picture is scaled.
///
/// Nested scenes (a layer, key/fill key, or alias ending at a Scene input)
/// are composed at the same grid in their Hold pose, up to
/// [`MAX_NESTED_SCENE_DEPTH`] levels and [`MAX_NESTED_SCENES`] distinct
/// scenes per render (Protocol 2.194).
///
/// `pose` is the point of the scene's animation drawn
/// ([`fm_model::Scene::posed`] with the pipeline size as the canvas).
#[allow(clippy::too_many_arguments)] // one render: scene, pose, sources, size
pub(crate) fn render_scene(
    project: &Project,
    scene: SceneId,
    pose: fm_model::fm_animation::ClipState,
    pipeline: &fm_sim::SimulatedPipeline,
    grades: &CompiledProjectGrades,
    shown_by: Option<InputId>,
    frame_number: u64,
    width: u32,
    height: u32,
) -> Result<ImageFrame, SceneRenderError> {
    let mut renderer = SceneRenderer {
        project,
        pipeline,
        grades,
        frame_number,
        nested: BTreeMap::new(),
        nesting: Vec::new(),
    };
    let composed = renderer.compose(scene, pose, shown_by, 0)?;
    if composed.width() == width && composed.height() == height {
        return Ok(composed);
    }
    scale_nearest(&composed, width, height).map_err(SceneRenderError::Scale)
}

struct SceneRenderer<'a> {
    project: &'a Project,
    pipeline: &'a fm_sim::SimulatedPipeline,
    grades: &'a CompiledProjectGrades,
    frame_number: u64,
    nested: BTreeMap<SceneId, ImageFrame>,
    nesting: Vec<SceneId>,
}

impl SceneRenderer<'_> {
    #[allow(clippy::too_many_lines)] // one pass over the scene graph
    fn compose(
        &mut self,
        scene: SceneId,
        pose: fm_model::fm_animation::ClipState,
        shown_by: Option<InputId>,
        depth: usize,
    ) -> Result<ImageFrame, SceneRenderError> {
        if self.nesting.contains(&scene) {
            return Err(SceneRenderError::NestedSceneCycle { scene });
        }
        if depth > MAX_NESTED_SCENE_DEPTH {
            return Err(SceneRenderError::NestedSceneDepth { scene });
        }
        if depth > 0
            && let Some(cached) = self.nested.get(&scene)
        {
            return Ok(cached.clone());
        }
        if depth > 0 && self.nested.len() >= MAX_NESTED_SCENES {
            return Err(SceneRenderError::NestedSceneCount { scene });
        }
        let project = self.project;
        let pipeline = self.pipeline;
        let grades = self.grades;
        let frame_number = self.frame_number;
        let model = project
            .scenes()
            .iter()
            .find(|candidate| candidate.id == scene)
            .ok_or(SceneRenderError::UnknownScene(scene))?
            .posed(pose, pipeline.width(), pipeline.height());
        let model = &model;
        let mut composition = Scene::new(
            pipeline.width(),
            pipeline.height(),
            Rgba8::new(
                model.background.red,
                model.background.green,
                model.background.blue,
                model.background.alpha,
            ),
        )
        .map_err(SceneRenderError::Scene)?;
        let resolver = SourceResolver::new(project);
        let history = MixFeedHistory::<ImageFrame>::new();
        let selection = shown_by.or_else(|| project.inputs().first().map(|input| input.id));
        let context = match selection {
            Some(input) => Some(
                resolver
                    .context(
                        MixSelection {
                            program: input,
                            preview: input,
                        },
                        &history,
                    )
                    .map_err(SceneRenderError::Resolve)?,
            ),
            None => None,
        };
        // Resolves one source through its alias chain: a concrete leaf draws
        // normally, a Scene input (or an alias ending at one) composes that
        // scene in its Hold pose, a feed draws black before its first commit,
        // and a cropped alias carries the project-pixel crop for this layer
        // (IN-024, Protocol 2.194).
        let resolve_layer = |input: InputId| -> Result<ResolvedSource, SceneRenderError> {
            let Some(context) = context.as_ref() else {
                return Err(SceneRenderError::UnknownInput(input));
            };
            let chosen = context
                .resolve_input(input)
                .map_err(SceneRenderError::Resolve)?;
            Ok(match &chosen.source {
                RenderSource::Input(concrete) => ResolvedSource {
                    key: SourceKey::Input(*concrete),
                    frame: SourceFrame::Leaf(*concrete),
                    crop: chosen.crop,
                    grade_input: Some(*concrete),
                },
                RenderSource::Scene(scene) => ResolvedSource {
                    key: SourceKey::Input(chosen.concrete),
                    frame: SourceFrame::Scene(*scene),
                    crop: chosen.crop,
                    grade_input: Some(chosen.concrete),
                },
                RenderSource::PreviousFrame { .. } | RenderSource::Black { .. } => ResolvedSource {
                    key: SourceKey::Input(input),
                    frame: SourceFrame::Black,
                    crop: chosen.crop,
                    grade_input: Some(input),
                },
            })
        };
        let mut sources: BTreeMap<SourceKey, (SourceId, SourceSpec)> = BTreeMap::new();

        for (index, layer) in model.layers.iter().enumerate() {
            if !layer.enabled {
                continue;
            }
            if composition.layers().len() == CompositionPlan::MAX_LAYERS {
                return Err(SceneRenderError::Plan(PlanError::TooManyLayers {
                    actual: composition.layers().len() + 1,
                    maximum: CompositionPlan::MAX_LAYERS,
                }));
            }
            let (requested, picked) = match layer.source {
                SourceRef::Scene(scene) => {
                    if !project
                        .scenes()
                        .iter()
                        .any(|candidate| candidate.id == scene)
                    {
                        return Err(SceneRenderError::UnknownScene(scene));
                    }
                    (
                        None,
                        ResolvedSource {
                            key: SourceKey::Scene(scene),
                            frame: SourceFrame::Scene(scene),
                            crop: None,
                            grade_input: None,
                        },
                    )
                }
                SourceRef::Input(id) => {
                    let requested = project
                        .inputs()
                        .iter()
                        .find(|candidate| candidate.id == id)
                        .ok_or(SceneRenderError::UnknownInput(id))?;
                    (Some(requested), resolve_layer(requested.id)?)
                }
            };
            match picked.frame {
                SourceFrame::Leaf(render) => {
                    let source = project
                        .inputs()
                        .iter()
                        .find(|candidate| candidate.id == render)
                        .ok_or(SceneRenderError::UnknownInput(render))?;
                    validate_input(source)?;
                }
                SourceFrame::Scene(nested) => {
                    if !project
                        .scenes()
                        .iter()
                        .any(|candidate| candidate.id == nested)
                    {
                        return Err(SceneRenderError::UnknownScene(nested));
                    }
                }
                SourceFrame::Black => {}
            }
            validate_bounds(
                index,
                layer.crop,
                layer.mask,
                pipeline.width(),
                pipeline.height(),
            )?;
            // A cropped alias pre-crops the rendered picture; the layer's own
            // crop is translated into that smaller picture, while a mask or a
            // key would need its own translation and is refused.
            let mut draw_layer = layer.clone();
            if let Some(alias_crop) = picked.crop {
                if layer.mask.is_some() || layer.key.is_some() {
                    return Err(SceneRenderError::AliasCropComposition { layer: index });
                }
                if let Some(layer_crop) = layer.crop {
                    let Some(translated) = translate_layer_crop(layer_crop, alias_crop) else {
                        return Err(SceneRenderError::AliasCropComposition { layer: index });
                    };
                    draw_layer.crop = Some(translated);
                }
            }
            // The alias's own effects apply after its crop and before the
            // layer's effects (IN-024).
            if let Some(Input {
                kind:
                    InputKind::Alias {
                        effects,
                        opacity,
                        mask,
                        ..
                    },
                ..
            }) = requested
            {
                let mut merged = effects.clone();
                merged.append(&mut draw_layer.effects);
                draw_layer.effects = merged;
                if let Some(mask) = mask {
                    if draw_layer.mask.is_some() {
                        return Err(SceneRenderError::AliasCropComposition { layer: index });
                    }
                    draw_layer.mask = Some(*mask);
                }
                draw_layer.opacity =
                    u8::try_from((u16::from(draw_layer.opacity) * u16::from(*opacity)) / 255)
                        .unwrap_or(0);
            }
            let token = scene_source_token(&mut sources, picked.key, picked.frame, picked.crop);
            // A key/fill key's input (SW-008, Protocol 2.194) renders like a
            // layer source; a cropped alias key is refused because its
            // sampling space would move.
            let key_token = match layer.key.and_then(fm_model::LayerKey::key_input) {
                Some(key_input) => {
                    let key_input = project
                        .inputs()
                        .iter()
                        .find(|candidate| candidate.id == key_input)
                        .ok_or(SceneRenderError::UnknownInput(key_input))?;
                    let key = resolve_layer(key_input.id)?;
                    if key.crop.is_some() {
                        return Err(SceneRenderError::AliasCropComposition { layer: index });
                    }
                    match key.frame {
                        SourceFrame::Leaf(render) => {
                            let source = project
                                .inputs()
                                .iter()
                                .find(|candidate| candidate.id == render)
                                .ok_or(SceneRenderError::UnknownInput(render))?;
                            validate_input(source)?;
                        }
                        SourceFrame::Scene(nested) => {
                            if !project
                                .scenes()
                                .iter()
                                .any(|candidate| candidate.id == nested)
                            {
                                return Err(SceneRenderError::UnknownScene(nested));
                            }
                        }
                        SourceFrame::Black => {}
                    }
                    Some(scene_source_token(
                        &mut sources,
                        key.key,
                        key.frame,
                        key.crop,
                    ))
                }
                None => None,
            };
            let mut source_layer = compositor_layer(token, &draw_layer, key_token);
            if let Some(grade) = picked.grade_input.and_then(|input| grades.input(input)) {
                source_layer = source_layer.with_grade(grade.clone());
            }
            if let Some(grade) = grades.layer(fm_model::SceneLayerRef::new(scene, layer.id)) {
                source_layer = source_layer.with_layer_grade(grade.clone());
            }
            composition.push_layer(source_layer);
        }

        let (plan, _) =
            compile_scene(&composition, OutputTarget::Program).map_err(SceneRenderError::Plan)?;
        self.nesting.push(scene);
        let mut frame_sources = Vec::with_capacity(sources.len());
        for (source, spec) in sources.into_values() {
            let mut frame = match spec.frame {
                SourceFrame::Leaf(input) => pipeline
                    .render_source(input, frame_number)
                    .map_err(SceneRenderError::Source)?,
                SourceFrame::Scene(nested) => self.compose(
                    nested,
                    fm_model::fm_animation::ClipState::Hold,
                    None,
                    depth + 1,
                )?,
                SourceFrame::Black => solid_color(
                    pipeline.width(),
                    pipeline.height(),
                    Rgba8::new(0, 0, 0, u8::MAX),
                )
                .map_err(SceneRenderError::Frame)?,
            };
            if let Some(crop) = spec.crop {
                frame = fm_video::crop(
                    &frame,
                    CropRect::new(crop.x, crop.y, crop.width, crop.height),
                )
                .map_err(SceneRenderError::Crop)?;
            }
            frame_sources.push((source, frame));
        }
        let bindings = frame_sources
            .iter()
            .map(|(source, frame)| CpuSourceFrame::new(*source, frame))
            .collect::<Vec<_>>();
        let composed = execute_cpu(&plan, &bindings).map_err(SceneRenderError::Cpu)?;
        self.nesting.pop();
        if depth > 0 {
            self.nested.insert(scene, composed.clone());
        }
        Ok(composed)
    }
}

/// Tokens one source by its resolved key, sharing a picture between aliases
/// of the same concrete input or scene.
fn scene_source_token(
    sources: &mut BTreeMap<SourceKey, (SourceId, SourceSpec)>,
    key: SourceKey,
    frame: SourceFrame,
    crop: Option<fm_model::CropRect>,
) -> SourceId {
    if let Some((token, _)) = sources.get(&key) {
        return *token;
    }
    let token = SourceId::new(u64::try_from(sources.len()).unwrap_or(u64::MAX));
    sources.insert(key, (token, SourceSpec { frame, crop }));
    token
}

/// Translates `layer`'s crop into `alias`'s pre-cropped picture, or `None`
/// when the layer crop reaches outside the alias crop.
fn translate_layer_crop(
    layer: fm_model::CropRect,
    alias: fm_model::CropRect,
) -> Option<fm_model::CropRect> {
    let right = layer.x.checked_add(layer.width)?;
    let bottom = layer.y.checked_add(layer.height)?;
    let alias_right = alias.x.checked_add(alias.width)?;
    let alias_bottom = alias.y.checked_add(alias.height)?;
    if layer.x < alias.x || layer.y < alias.y || right > alias_right || bottom > alias_bottom {
        return None;
    }
    Some(fm_model::CropRect::new(
        layer.x - alias.x,
        layer.y - alias.y,
        layer.width,
        layer.height,
    ))
}

fn validate_input(input: &Input) -> Result<(), SceneRenderError> {
    if matches!(
        &input.kind,
        InputKind::Simulated(simulated)
            if matches!(simulated.video, SimulatedVideo::Bars | SimulatedVideo::Solid(_))
    ) {
        return Ok(());
    }
    Err(SceneRenderError::UnsupportedInput { input: input.id })
}

fn validate_bounds(
    layer: usize,
    crop: Option<fm_model::CropRect>,
    mask: Option<fm_model::RectMask>,
    source_width: u32,
    source_height: u32,
) -> Result<(), SceneRenderError> {
    let (width, height) = crop.map_or(Ok((source_width, source_height)), |crop| {
        let right = crop
            .x
            .checked_add(crop.width)
            .ok_or(SceneRenderError::CropBoundsOverflow { layer })?;
        let bottom = crop
            .y
            .checked_add(crop.height)
            .ok_or(SceneRenderError::CropBoundsOverflow { layer })?;
        if right > source_width || bottom > source_height {
            return Err(SceneRenderError::CropOutOfBounds {
                layer,
                width: source_width,
                height: source_height,
            });
        }
        Ok((crop.width, crop.height))
    })?;
    let Some(mask) = mask else { return Ok(()) };
    let right = mask
        .x
        .checked_add(mask.width)
        .ok_or(SceneRenderError::MaskBoundsOverflow { layer })?;
    let bottom = mask
        .y
        .checked_add(mask.height)
        .ok_or(SceneRenderError::MaskBoundsOverflow { layer })?;
    if right > width || bottom > height {
        return Err(SceneRenderError::MaskOutOfBounds {
            layer,
            width,
            height,
        });
    }
    Ok(())
}

fn compositor_layer(
    token: SourceId,
    layer: &fm_model::Layer,
    key_token: Option<SourceId>,
) -> SourceLayer {
    let geometry = layer.geometry;
    let rotation = match geometry.rotation {
        fm_model::Rotation::Deg0 => Rotation::Deg0,
        fm_model::Rotation::Deg90 => Rotation::Deg90,
        fm_model::Rotation::Deg180 => Rotation::Deg180,
        fm_model::Rotation::Deg270 => Rotation::Deg270,
    };
    let mut result = SourceLayer::new(
        token,
        layer.z_order,
        Transform::new(
            geometry.translation_x,
            geometry.translation_y,
            geometry.width,
            geometry.height,
            rotation,
        ),
    )
    .with_rotation_millidegrees(geometry.tilt_millidegrees)
    .with_opacity(layer.opacity);
    if let Some(crop) = layer.crop {
        result = result.with_crop(CropRect::new(crop.x, crop.y, crop.width, crop.height));
    }
    if let Some(mask) = layer.mask {
        result = result.with_mask(
            RectMask::new(mask.x, mask.y, mask.width, mask.height).inverted(mask.invert),
        );
    }
    if let Some(key) = layer.key {
        result = with_layer_key(result, key, key_token);
    }
    for effect in &layer.effects {
        result = result.with_effect(Effect::new(effect.name.clone(), effect.parameters.clone()));
    }
    result
}

/// `layer` keyed by `key` (IN-020, SW-008): a chroma or luma key, or a
/// key/fill key whose matte is `key_token`'s picture, with the key's
/// refinement when it is not the identity. A key/fill key without a key
/// token leaves the layer undrawn.
fn with_layer_key(
    layer: SourceLayer,
    key: fm_model::LayerKey,
    key_token: Option<SourceId>,
) -> SourceLayer {
    let layer = match key {
        fm_model::LayerKey::Chroma(chroma) => {
            layer.with_key(fm_compositor::Key::Chroma(fm_compositor::ChromaKey::new(
                fm_compositor::Rgba8::new(chroma.red, chroma.green, chroma.blue, u8::MAX),
                chroma.similarity,
                chroma.smoothness,
                chroma.spill,
            )))
        }
        fm_model::LayerKey::Luma(luma) => layer.with_key(fm_compositor::Key::Luma(
            fm_compositor::LumaKey::new(luma.low, luma.softness, luma.invert).with_high(luma.high),
        )),
        fm_model::LayerKey::Fill(fill) => {
            let Some(key_token) = key_token else {
                return layer.with_enabled(false);
            };
            layer.with_key_fill(
                fm_compositor::KeyFill::new(
                    key_token,
                    fm_compositor::LumaKey::new(fill.low, fill.softness, fill.invert)
                        .with_high(fill.high),
                )
                .with_channel(match fill.channel {
                    fm_model::KeyChannel::Luma => fm_compositor::KeyChannel::Luma,
                    fm_model::KeyChannel::Alpha => fm_compositor::KeyChannel::Alpha,
                }),
            )
        }
    };
    let refinement = key.refinement();
    if refinement.is_identity() {
        return layer;
    }
    let despill = match refinement.despill {
        fm_model::KeyDespill::Off => None,
        fm_model::KeyDespill::Green { strength } => Some(fm_compositor::Despill::new(
            fm_compositor::Backing::Green,
            strength,
        )),
        fm_model::KeyDespill::Blue { strength } => Some(fm_compositor::Despill::new(
            fm_compositor::Backing::Blue,
            strength,
        )),
    };
    let mut compositor = fm_compositor::KeyRefinement::new()
        .with_clip(refinement.clip_black, refinement.clip_white)
        .with_choke(refinement.choke)
        .with_edge_softness(refinement.edge_softness);
    if refinement.light_wrap != 0 {
        compositor = compositor.with_light_wrap(fm_compositor::LightWrap::new(
            refinement.light_wrap,
            refinement.light_wrap_width,
        ));
    }
    if let Some(matte) = refinement.garbage_matte {
        compositor = compositor.with_garbage_matte(matte);
    }
    if let Some(despill) = despill {
        compositor = compositor.with_despill(despill);
    }
    layer.with_key_refinement(compositor)
}
