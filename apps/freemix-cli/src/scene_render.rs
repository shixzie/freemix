use core::fmt;
use std::collections::BTreeMap;

use fm_compositor::{
    AlphaMode, CompositionPlan, CpuExecutionError, CpuSourceFrame, Effect, FlattenError,
    FlattenExecutionError, FlattenLimits, FlattenMode, FlattenPlan, OutputTarget, PlanError,
    RectMask, Rotation, Scene, SceneError, SceneGraph, SourceId, SourceLayer, Transform,
    execute_flatten_cpu, plan_flatten,
};
use fm_engine::CompiledProjectGrades;
use fm_model::{
    Input, InputKind, MixFeedHistory, MixSelection, Project, RenderSource, ResolveError,
    SceneFlattenMode, SimulatedVideo, SourceRef, SourceResolver,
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
    Flatten(FlattenError),
    NestedSceneDepth {
        scene: SceneId,
    },
    NestedSceneCycle {
        scene: SceneId,
    },
    NestedSceneCount {
        scene: SceneId,
    },
    FrameSizeMismatch {
        flattened_width: u32,
        flattened_height: u32,
        reference_width: u32,
        reference_height: u32,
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
            Self::Flatten(error) => error.fmt(formatter),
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
            Self::FrameSizeMismatch {
                flattened_width,
                flattened_height,
                reference_width,
                reference_height,
            } => write!(
                formatter,
                "flattened frame {flattened_width}x{flattened_height} differs from reference \
                 {reference_width}x{reference_height}"
            ),
        }
    }
}

impl std::error::Error for SceneRenderError {}

/// Where one resolved source picture comes from.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SourceFrame {
    Leaf(InputId),
    Scene(SceneId),
    Black,
}

#[derive(Clone, Copy, Debug)]
struct ResolvedSource {
    frame: SourceFrame,
    crop: Option<fm_model::CropRect>,
    grade_input: Option<InputId>,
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
/// scenes per render (Protocol 2.194). Reachable project scenes and their
/// grades map into the compositor's flatten planner with each scene's
/// authored [`SceneFlattenMode`]: `auto` may hoist an exact full-frame
/// single-layer nested scene into its consumer, while `precompose` keeps a
/// deliberate shared intermediate; nested scene sources use premultiplied
/// alpha.
///
/// `pose` is the point of the scene's animation drawn
/// ([`fm_model::Scene::posed`] with the pipeline size as the canvas).
const LEAF_SOURCE_BASE: u64 = 1 << 63;
const CLI_FLATTEN_LIMITS: FlattenLimits = FlattenLimits {
    max_depth: MAX_NESTED_SCENE_DEPTH,
    max_scenes: MAX_NESTED_SCENES + 1,
    max_live_intermediates: MAX_NESTED_SCENES,
    max_intermediate_bytes: FlattenLimits::DEFAULT_MAX_INTERMEDIATE_BYTES,
};

#[derive(Default)]
struct GraphIds {
    scenes: BTreeMap<SceneId, SourceId>,
    scene_by_source: BTreeMap<SourceId, SceneId>,
    leaf_ids: BTreeMap<SourceFrame, SourceId>,
    next_scene: u64,
    next_leaf: u64,
}

impl GraphIds {
    fn scene(&mut self, scene: SceneId) -> SourceId {
        let source = SourceId::new(self.next_scene);
        self.next_scene = self.next_scene.saturating_add(1);
        self.scenes.insert(scene, source);
        self.scene_by_source.insert(source, scene);
        source
    }

    fn leaf(&mut self, frame: SourceFrame) -> SourceId {
        if let Some(&source) = self.leaf_ids.get(&frame) {
            return source;
        }
        let source = SourceId::new(LEAF_SOURCE_BASE.saturating_add(self.next_leaf));
        self.next_leaf = self.next_leaf.saturating_add(1);
        self.leaf_ids.insert(frame, source);
        source
    }
}

struct PreparedComposition {
    plan: FlattenPlan,
    leaf_frames: BTreeMap<SourceId, SourceFrame>,
}

struct GraphBuilder<'a> {
    project: &'a Project,
    pipeline: &'a fm_sim::SimulatedPipeline,
    grades: &'a CompiledProjectGrades,
    graph: SceneGraph,
    ids: GraphIds,
    leaf_frames: BTreeMap<SourceId, SourceFrame>,
}

impl GraphBuilder<'_> {
    fn map_scene(
        &mut self,
        scene_id: SceneId,
        pose: fm_model::fm_animation::ClipState,
        shown_by: Option<InputId>,
        depth: usize,
    ) -> Result<SourceId, SceneRenderError> {
        if depth > MAX_NESTED_SCENE_DEPTH {
            return Err(SceneRenderError::NestedSceneDepth { scene: scene_id });
        }
        if let Some(&source) = self.ids.scenes.get(&scene_id) {
            return Ok(source);
        }
        if depth > 0 && self.ids.scenes.len() > MAX_NESTED_SCENES {
            return Err(SceneRenderError::NestedSceneCount { scene: scene_id });
        }
        let project = self.project;
        let model = project
            .scenes()
            .iter()
            .find(|candidate| candidate.id == scene_id)
            .ok_or(SceneRenderError::UnknownScene(scene_id))?;
        let source = self.ids.scene(scene_id);
        let composed = self.build_scene(model, pose, shown_by, depth)?;
        let mode = match project.scene_flatten_mode(scene_id) {
            SceneFlattenMode::Auto => FlattenMode::Auto,
            SceneFlattenMode::Precompose => FlattenMode::Precompose,
        };
        self.graph
            .insert_with_mode(source, composed, mode)
            .map_err(SceneRenderError::Flatten)?;
        Ok(source)
    }

    fn source_for_frame(
        &mut self,
        frame: SourceFrame,
        depth: usize,
    ) -> Result<SourceId, SceneRenderError> {
        match frame {
            SourceFrame::Scene(scene) => self.map_scene(
                scene,
                fm_model::fm_animation::ClipState::Hold,
                None,
                depth + 1,
            ),
            SourceFrame::Leaf(_) | SourceFrame::Black => {
                if let Some(&source) = self.ids.leaf_ids.get(&frame) {
                    return Ok(source);
                }
                let source = self.ids.leaf(frame);
                self.leaf_frames.insert(source, frame);
                Ok(source)
            }
        }
    }

    #[allow(clippy::too_many_lines)] // one pass over layers, resolved sources, and alias state
    fn build_scene(
        &mut self,
        scene_model: &fm_model::Scene,
        pose: fm_model::fm_animation::ClipState,
        shown_by: Option<InputId>,
        depth: usize,
    ) -> Result<Scene, SceneRenderError> {
        let project = self.project;
        let pipeline = self.pipeline;
        let grades = self.grades;
        let model = scene_model.posed(pose, pipeline.width(), pipeline.height());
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
                    frame: SourceFrame::Leaf(*concrete),
                    crop: chosen.crop,
                    grade_input: Some(*concrete),
                },
                RenderSource::Scene(scene) => ResolvedSource {
                    frame: SourceFrame::Scene(*scene),
                    crop: chosen.crop,
                    grade_input: Some(chosen.concrete),
                },
                RenderSource::PreviousFrame { .. } | RenderSource::Black { .. } => ResolvedSource {
                    frame: SourceFrame::Black,
                    crop: chosen.crop,
                    grade_input: Some(input),
                },
            })
        };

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
            let mut effective_crop = draw_layer.crop;
            if let Some(alias_crop) = picked.crop {
                validate_source_crop(alias_crop, pipeline.width(), pipeline.height())?;
                if layer.mask.is_some() || layer.key.is_some() {
                    return Err(SceneRenderError::AliasCropComposition { layer: index });
                }
                if let Some(layer_crop) = layer.crop {
                    if translate_layer_crop(layer_crop, alias_crop).is_none() {
                        return Err(SceneRenderError::AliasCropComposition { layer: index });
                    }
                    effective_crop = Some(layer_crop);
                } else {
                    effective_crop = Some(alias_crop);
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
            let token = self.source_for_frame(picked.frame, depth)?;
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
                    Some(self.source_for_frame(key.frame, depth)?)
                }
                None => None,
            };
            draw_layer.crop = effective_crop;
            let mut source_layer = compositor_layer(token, &draw_layer, key_token);
            if matches!(picked.frame, SourceFrame::Scene(_)) {
                source_layer = source_layer.with_alpha_mode(AlphaMode::Premultiplied);
            }
            if let Some(grade) = picked.grade_input.and_then(|input| grades.input(input)) {
                source_layer = source_layer.with_grade(grade.clone());
            }
            if let Some(grade) =
                grades.layer(fm_model::SceneLayerRef::new(scene_model.id, layer.id))
            {
                source_layer = source_layer.with_layer_grade(grade.clone());
            }
            composition.push_layer(source_layer);
        }
        Ok(composition)
    }
}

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
    let renderer = SceneRenderer {
        project,
        pipeline,
        grades,
        frame_number,
    };
    let composed = renderer.compose(scene, pose, shown_by)?;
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
}

impl SceneRenderer<'_> {
    fn prepare(
        &self,
        scene: SceneId,
        pose: fm_model::fm_animation::ClipState,
        shown_by: Option<InputId>,
    ) -> Result<PreparedComposition, SceneRenderError> {
        let mut builder = GraphBuilder {
            project: self.project,
            pipeline: self.pipeline,
            grades: self.grades,
            graph: SceneGraph::new(),
            ids: GraphIds::default(),
            leaf_frames: BTreeMap::new(),
        };
        let root = builder.map_scene(scene, pose, shown_by, 0)?;
        let plan = plan_flatten(
            &builder.graph,
            root,
            OutputTarget::Program,
            CLI_FLATTEN_LIMITS,
        )
        .map_err(|error| map_flatten_error(error, &builder.ids, scene))?;
        Ok(PreparedComposition {
            plan,
            leaf_frames: builder.leaf_frames,
        })
    }

    fn compose(
        &self,
        scene: SceneId,
        pose: fm_model::fm_animation::ClipState,
        shown_by: Option<InputId>,
    ) -> Result<ImageFrame, SceneRenderError> {
        let prepared = self.prepare(scene, pose, shown_by)?;
        let mut frames = Vec::with_capacity(prepared.leaf_frames.len());
        for (&source, &frame) in &prepared.leaf_frames {
            let image = match frame {
                SourceFrame::Leaf(input) => self
                    .pipeline
                    .render_source(input, self.frame_number)
                    .map_err(SceneRenderError::Source)?,
                SourceFrame::Black => solid_color(
                    self.pipeline.width(),
                    self.pipeline.height(),
                    Rgba8::new(0, 0, 0, u8::MAX),
                )
                .map_err(SceneRenderError::Frame)?,
                SourceFrame::Scene(_) => {
                    return Err(SceneRenderError::Flatten(FlattenError::UnknownScene(
                        source,
                    )));
                }
            };
            frames.push((source, image));
        }
        let bindings = frames
            .iter()
            .map(|(source, frame)| CpuSourceFrame::new(*source, frame))
            .collect::<Vec<_>>();
        let output =
            execute_flatten_cpu(&prepared.plan, &bindings).map_err(map_flatten_execution_error)?;
        Ok(output.frame)
    }
}

fn map_flatten_error(error: FlattenError, ids: &GraphIds, root: SceneId) -> SceneRenderError {
    match error {
        FlattenError::SceneCycle { scene } => ids.scene_by_source.get(&scene).map_or_else(
            || SceneRenderError::Flatten(FlattenError::SceneCycle { scene }),
            |&scene| SceneRenderError::NestedSceneCycle { scene },
        ),
        FlattenError::DepthExceeded {
            scene,
            depth,
            maximum,
        } => ids.scene_by_source.get(&scene).map_or_else(
            || {
                SceneRenderError::Flatten(FlattenError::DepthExceeded {
                    scene,
                    depth,
                    maximum,
                })
            },
            |&scene| SceneRenderError::NestedSceneDepth { scene },
        ),
        FlattenError::TooManyScenes { .. } => SceneRenderError::NestedSceneCount { scene: root },
        FlattenError::Plan { error, .. } => SceneRenderError::Plan(error),
        other => SceneRenderError::Flatten(other),
    }
}

fn map_flatten_execution_error(error: FlattenExecutionError) -> SceneRenderError {
    match error {
        FlattenExecutionError::Source(error) | FlattenExecutionError::Scene { error, .. } => {
            SceneRenderError::Cpu(error)
        }
        FlattenExecutionError::AmbiguousSource(source) => {
            SceneRenderError::Cpu(CpuExecutionError::DuplicateSource(source))
        }
        FlattenExecutionError::FrameSizeMismatch {
            flattened_width,
            flattened_height,
            reference_width,
            reference_height,
        } => SceneRenderError::FrameSizeMismatch {
            flattened_width,
            flattened_height,
            reference_width,
            reference_height,
        },
    }
}

fn validate_source_crop(
    rect: fm_model::CropRect,
    width: u32,
    height: u32,
) -> Result<(), SceneRenderError> {
    if rect.width == 0 {
        return Err(SceneRenderError::Crop(CropError::ZeroWidth));
    }
    if rect.height == 0 {
        return Err(SceneRenderError::Crop(CropError::ZeroHeight));
    }
    let right = rect
        .x
        .checked_add(rect.width)
        .ok_or(SceneRenderError::Crop(CropError::BoundsOverflow))?;
    let bottom = rect
        .y
        .checked_add(rect.height)
        .ok_or(SceneRenderError::Crop(CropError::BoundsOverflow))?;
    if right > width || bottom > height {
        return Err(SceneRenderError::Crop(CropError::OutOfBounds {
            frame_width: width,
            frame_height: height,
        }));
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_engine::CompiledProjectGrades;
    use fm_model::fm_animation::ClipState;
    use fm_model::{
        Input, InputKind, Layer, LayerGeometry, Project, ProjectSettings, Rotation,
        SceneFlattenMode, SimulatedAudio, SimulatedInput, SimulatedVideo, SolidColor, SourceRef,
    };
    use fm_types::{
        AudioFormat, ChannelLayout, ColorMetadata, FrameRate, InputId, PixelFormat, ProjectId,
        SampleFormat, SampleRate, ScanMode, SceneId, VideoDimensions, VideoFormat,
    };

    use super::{SceneRenderer, render_scene};

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn scene(value: u128) -> SceneId {
        SceneId::new(NonZeroU128::new(value).unwrap())
    }

    fn project() -> Project {
        let frame_rate = FrameRate::new(25, 1).unwrap();
        let mut project = Project::new(
            ProjectId::new(NonZeroU128::new(7).unwrap()),
            "Flatten",
            ProjectSettings {
                frame_rate,
                video: VideoFormat {
                    dimensions: VideoDimensions::new(4, 4).unwrap(),
                    frame_rate,
                    pixel_format: PixelFormat::Rgba8,
                    scan: ScanMode::Progressive,
                    color: ColorMetadata::default(),
                },
                audio: AudioFormat {
                    sample_rate: SampleRate::new(48_000).unwrap(),
                    sample_format: SampleFormat::F32,
                    channels: ChannelLayout::stereo(),
                },
            },
        );
        project.add_input(Input {
            id: input(1),
            name: "Fill".into(),
            kind: InputKind::Simulated(SimulatedInput::new(
                SimulatedVideo::Solid(SolidColor::new(255, 255, 255, 255)),
                SimulatedAudio::Silence,
            )),
            required_capabilities: Vec::new(),
        });
        let layer = |id: u32, source: SourceRef| Layer {
            id: fm_model::LayerId::new(id).unwrap(),
            name: format!("Layer {id}"),
            source,
            enabled: true,
            geometry: LayerGeometry::new(0, 0, 4, 4, Rotation::Deg0),
            crop: None,
            mask: None,
            key: None,
            effects: Vec::new(),
            opacity: u8::MAX,
            z_order: 0,
        };
        project.add_scene(fm_model::Scene {
            id: scene(20),
            name: "Nested".into(),
            background: fm_model::Rgba8::new(0, 0, 0, 0),
            layers: vec![layer(1, SourceRef::Input(input(1)))],
            animation: fm_model::SceneAnimation::default(),
        });
        project.add_scene(fm_model::Scene {
            id: scene(10),
            name: "Parent".into(),
            background: fm_model::Rgba8::new(0, 0, 255, 255),
            layers: vec![layer(2, SourceRef::Scene(scene(20)))],
            animation: fm_model::SceneAnimation::default(),
        });
        project
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn authored_flatten_mode_reaches_the_cli_plan_and_both_modes_render_identically() {
        let mut project = project();
        let pipeline = crate::app::simulated_pipeline(&project, 4, 4).unwrap();
        let grades = CompiledProjectGrades::default();
        let plan = |project: &Project| {
            let renderer = SceneRenderer {
                project,
                pipeline: &pipeline,
                grades: &grades,
                frame_number: 0,
            };
            let prepared = renderer.prepare(scene(10), ClipState::Hold, None).unwrap();
            (
                prepared.plan.hoisted().len(),
                prepared.plan.intermediates().len(),
            )
        };
        let auto = plan(&project);
        assert_eq!(auto, (1, 0));
        let auto_image = render_scene(
            &project,
            scene(10),
            ClipState::Hold,
            &pipeline,
            &grades,
            None,
            0,
            4,
            4,
        )
        .unwrap();
        project
            .set_scene_flatten_mode(scene(20), SceneFlattenMode::Precompose)
            .unwrap();
        let precompose = plan(&project);
        assert_eq!(precompose, (0, 1));
        let precompose_image = render_scene(
            &project,
            scene(10),
            ClipState::Hold,
            &pipeline,
            &grades,
            None,
            0,
            4,
            4,
        )
        .unwrap();
        assert_eq!(auto_image.pixels(), precompose_image.pixels());
        for image in [&auto_image, &precompose_image] {
            for y in 0..4 {
                for x in 0..4 {
                    let pixel = image.pixel(x, y).unwrap();
                    assert_eq!([pixel.r, pixel.g, pixel.b, pixel.a], [255, 255, 255, 255]);
                }
            }
        }
    }
}
