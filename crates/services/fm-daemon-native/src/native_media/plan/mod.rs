//! Pure native project planning: routes, scenes, aliases, stingers, and
//! `NativeProjectPlan` compilation and live scene refresh.
//!
//! Extracted mechanically from `native_media.rs`; the root module re-exports
//! the public items so existing paths stay stable.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    sync::Arc,
};

use fm_audio::{GroupState, MasterMixer, MixBus, MixerGroup};
use fm_clock::ClockTime;
use fm_compositor::{
    AlphaMode, CompiledGrade, CompositionPlan, Effect as CompositorEffect, FlattenError,
    FlattenLimits, FlattenMode, OutputTarget, PlanError, RectMask as CompositorRectMask,
    Rgba8 as CompositorRgba8, Rotation as CompositorRotation, Scene as CompositorScene, SceneGraph,
    SourceId, SourceLayer, Transform, compile_scene, plan_flatten,
};
use fm_engine::FrameResult;
use fm_gpu::NativeTexture;
use fm_model::{
    InputAudioStripState, InputKind, Project, Rotation, SceneFlattenMode, SceneLayerRef, SourceRef,
    StingerAudioPolicy as ModelStingerAudioPolicy,
};
use fm_types::{BusId, FrameRate, InputId, OutputId, SceneId, VideoDimensions};

use super::{
    NATIVE_PROJECT_IN_FLIGHT_SLOTS, NativeMasterError, NativeOverlaySource, NativeProgramOverlay,
    NativeProjectGrades, NativeProjectMixPlan, NativeSourceRenderError,
    RGBA16_FLOAT_BYTES_PER_PIXEL, native_project_mix_plan, stinger_frame_deadline,
};

mod audio;

use audio::AudioPlanState;

/// Resource bounds applied while compiling native scenes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeProjectLimits {
    pub max_reachable_scenes: usize,
    pub max_total_active_layers: usize,
    pub max_transient_rgba16f_bytes: u64,
}

impl NativeProjectLimits {
    pub const DEFAULT_MAX_REACHABLE_SCENES: usize = 64;
    pub const DEFAULT_MAX_TOTAL_ACTIVE_LAYERS: usize = 64;
    pub const DEFAULT_MAX_TRANSIENT_RGBA16F_BYTES: u64 = 512 * 1024 * 1024;
}

impl Default for NativeProjectLimits {
    fn default() -> Self {
        Self {
            max_reachable_scenes: Self::DEFAULT_MAX_REACHABLE_SCENES,
            max_total_active_layers: Self::DEFAULT_MAX_TOTAL_ACTIVE_LAYERS,
            max_transient_rgba16f_bytes: Self::DEFAULT_MAX_TRANSIENT_RGBA16F_BYTES,
        }
    }
}

/// A schema input's native video realization route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeVideoRoute {
    Leaf(InputId),
    Scene(SceneId),
}

/// The textures a mix feed shows this tick: the Program and Preview frames
/// committed by the previous tick (IN-025).
#[derive(Clone, Copy, Default)]
pub struct NativeFeedFrames<'a> {
    pub program: Option<&'a NativeTexture>,
    pub preview: Option<&'a NativeTexture>,
}

impl<'a> NativeFeedFrames<'a> {
    pub(super) fn get(self, feed: fm_model::MixFeed) -> Option<&'a NativeTexture> {
        match feed {
            fm_model::MixFeed::Program => self.program,
            fm_model::MixFeed::Preview => self.preview,
        }
    }
}

/// A schema input's recursively resolved native audio terminal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeAudioRoute {
    Leaf(InputId),
    Silence,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum NativeSceneSource {
    Leaf(InputId),
    Scene(SceneId),
    /// A Program or Preview feed's committed picture, falling back to the
    /// plan's synthetic black scene before the first commit (IN-025).
    Feed {
        input: InputId,
        feed: fm_model::MixFeed,
    },
    /// An alias's concrete picture, cropped in project pixels (IN-024).
    Alias {
        input: InputId,
        source: NativeAliasSource,
        crop: [u32; 4],
    },
}

/// Where a cropped alias's picture comes from.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum NativeAliasSource {
    Leaf(InputId),
    Scene(SceneId),
    Feed(fm_model::MixFeed),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct NativeAliasCrop {
    pub(super) source: NativeAliasSource,
    pub(super) crop: [u32; 4],
    pub(super) mask: Option<fm_model::RectMask>,
    pub(super) opacity: u8,
}

/// An alias's own layer state, merged into a scene layer that draws it
/// (IN-024).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NativeAliasLayer {
    pub(super) effects: Vec<fm_model::LayerEffect>,
    pub(super) mask: Option<fm_model::RectMask>,
    pub(super) opacity: u8,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NativeScenePlan {
    pub(super) id: SceneId,
    pub(super) output: SourceId,
    pub(super) composition: CompositionPlan,
    /// The scene as drawn, posed per frame while it animates: the
    /// followed model with every layer whose source the plan does not draw
    /// disabled.
    pub(super) model: Arc<fm_model::Scene>,
    /// The scene as authored (the engine's model the plan last followed).
    pub(super) followed: Arc<fm_model::Scene>,
    /// Each layer's source token, in scene order.
    pub(super) layer_tokens: Vec<SourceId>,
    /// Each layer's key/fill key input token (SW-008, Protocol 2.194), in
    /// scene order; `None` for a layer without a key/fill key or whose key
    /// input draws no picture (such a key/fill layer is not drawn).
    pub(super) key_tokens: Vec<Option<SourceId>>,
    /// Every Scene input showing this scene, ascending.
    pub(super) inputs: Vec<InputId>,
    pub(super) sources: Vec<(SourceId, NativeSceneSource)>,
    /// The synthetic black scene a feed layer falls back to, when the
    /// project has feeds (IN-025).
    pub(super) black_scene: Option<SceneId>,
    /// The last engine model a refresh declined to follow, with the other
    /// scenes' drawn-layer count it was checked against: the same model
    /// under the same budget is not rebuilt (and rejected) again each frame.
    pub(super) rejected: Option<(Arc<fm_model::Scene>, usize)>,
    /// Each alias input's own layer state, merged into a scene layer that
    /// draws it (IN-024).
    pub(super) alias_layers: BTreeMap<InputId, NativeAliasLayer>,
    /// The scene's authored flatten mode when another scene references it
    /// (SW-018).
    pub(super) flatten_mode: SceneFlattenMode,
    /// Layers hoisted out of nested Auto scenes into this static plan
    /// (SW-018).
    pub(super) hoisted_layers: usize,
    /// Nested scenes whose layers were hoisted into this static plan.
    pub(super) hoisted_scenes: BTreeSet<SceneId>,
    /// The unflattened static composition, used when a hoisted nested
    /// scene has to recompile this frame or a recompilation declines.
    pub(super) plain_composition: CompositionPlan,
    /// Source bindings needed by the static flattened composition.
    pub(super) flatten_sources: Vec<(SourceId, NativeSceneSource)>,
    /// Scene dependencies of `flatten_sources`, used when the static plan
    /// renders without recompiling for a pose or grade.
    pub(super) flatten_dependencies: Vec<SceneId>,
}

#[cfg(test)]
thread_local! {
    /// How many scene rebuilds [`NativeProjectPlan::refresh_scene_models`]
    /// has attempted on this thread.
    pub(super) static SCENE_REFRESH_REBUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `model` with each alias layer's own effects merged ahead of the layer's
/// effects (IN-024). A layer drawing the alias applies them in order; the
/// alias crop, when any, already selected the layer's picture.
fn scene_with_alias_layers(
    model: &fm_model::Scene,
    alias_layers: &BTreeMap<InputId, NativeAliasLayer>,
) -> fm_model::Scene {
    if alias_layers.is_empty() {
        return model.clone();
    }
    let mut model = model.clone();
    for layer in &mut model.layers {
        let SourceRef::Input(input) = layer.source else {
            continue;
        };
        let Some(alias) = alias_layers.get(&input) else {
            continue;
        };
        let mut merged = alias.effects.clone();
        merged.append(&mut layer.effects);
        layer.effects = merged;
        if let Some(mask) = alias.mask {
            layer.mask = Some(mask);
        }
        layer.opacity =
            u8::try_from(u16::from(layer.opacity) * u16::from(alias.opacity) / 255).unwrap_or(0);
    }
    model
}

/// `model` as drawn with no animation: every layer's anchor resolved, so
/// its stored tilt turns about its anchor (SW-006).
fn resolved_scene(model: &fm_model::Scene) -> fm_model::Scene {
    model.posed(fm_model::fm_animation::ClipState::Static, 1, 1)
}

/// Compiles one scene's layers into its native composition, each enabled
/// layer bound to its source token (`layer_tokens`, one per layer in scene
/// order) and a key/fill layer to its key input's token (`key_tokens`,
/// SW-008). The plan compiles every scene in its static pose and ungraded; a
/// frame that shows a scene mid In or Out phase recompiles it posed (GX-011
/// stage 5), and a frame of a scene with graded layers recompiles it with
/// each layer's grade (SW-019, from `grades`), which the compositor applies
/// after the source's input grade and before the layer transform. A layer
/// drawing a nested scene through a Scene input first carries that input's
/// grade over the nested scene's picture (a leaf's input grade is applied to
/// its frame before composition instead).
fn native_scene_build(
    scene_id: SceneId,
    model: &fm_model::Scene,
    layer_tokens: &[SourceId],
    key_tokens: &[Option<SourceId>],
    width: u32,
    height: u32,
    grades: NativeSceneGrades<'_>,
) -> Result<CompositorScene, NativeProjectPlanError> {
    let mut scene = CompositorScene::new(
        width,
        height,
        CompositorRgba8::new(
            model.background.red,
            model.background.green,
            model.background.blue,
            model.background.alpha,
        ),
    )
    .map_err(|error| NativeProjectPlanError::Scene {
        scene: scene_id,
        error,
    })?;
    for ((layer, &token), &key_token) in model.layers.iter().zip(layer_tokens).zip(key_tokens) {
        let geometry = layer.geometry;
        let rotation = match geometry.rotation {
            Rotation::Deg0 => CompositorRotation::Deg0,
            Rotation::Deg90 => CompositorRotation::Deg90,
            Rotation::Deg180 => CompositorRotation::Deg180,
            Rotation::Deg270 => CompositorRotation::Deg270,
        };
        let mut native_layer = SourceLayer::new(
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
        .with_enabled(layer.enabled)
        .with_opacity(layer.opacity)
        // Native source textures are premultiplied linear-light working
        // pixels; the GPU executor ignores alpha_mode, while the flatten
        // planner uses it to prove Auto hoisting exact.
        .with_alpha_mode(AlphaMode::Premultiplied);
        if let Some(crop) = layer.crop {
            native_layer = native_layer.with_crop(fm_compositor::CropRect::new(
                crop.x,
                crop.y,
                crop.width,
                crop.height,
            ));
        }
        if let Some(mask) = layer.mask {
            native_layer = native_layer.with_mask(
                CompositorRectMask::new(mask.x, mask.y, mask.width, mask.height)
                    .inverted(mask.invert),
            );
        }
        if let Some(key) = layer.key {
            native_layer = with_native_layer_key(native_layer, key, key_token);
        }
        for effect in &layer.effects {
            native_layer = native_layer.with_effect(CompositorEffect::new(
                effect.name.clone(),
                effect.parameters.clone(),
            ));
        }
        if let Some(grade) = grades.scene_input(layer.source) {
            native_layer = native_layer.with_grade(Arc::clone(grade));
        }
        if let Some(grade) = grades.layers.get(&SceneLayerRef::new(scene_id, layer.id)) {
            native_layer = native_layer.with_layer_grade(Arc::clone(grade));
        }
        scene.push_layer(native_layer);
    }
    Ok(scene)
}

fn native_scene_composition(
    scene_id: SceneId,
    model: &fm_model::Scene,
    layer_tokens: &[SourceId],
    key_tokens: &[Option<SourceId>],
    width: u32,
    height: u32,
    grades: NativeSceneGrades<'_>,
) -> Result<CompositionPlan, NativeProjectPlanError> {
    let scene = native_scene_build(
        scene_id,
        model,
        layer_tokens,
        key_tokens,
        width,
        height,
        grades,
    )?;
    let (composition, _) = compile_scene(&scene, OutputTarget::Program).map_err(|error| {
        NativeProjectPlanError::Composition {
            scene: scene_id,
            error,
        }
    })?;
    Ok(composition)
}

/// `layer` keyed by `key` (IN-020, SW-008): a chroma or luma key, or a
/// key/fill key whose matte is `key_token`'s picture, with the key's
/// refinement when it is not the identity. A key/fill key without a key
/// token leaves the layer undrawn.
fn with_native_layer_key(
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
    match refinement.despill {
        fm_model::KeyDespill::Off => {}
        fm_model::KeyDespill::Green { strength } => {
            compositor = compositor.with_despill(fm_compositor::Despill::new(
                fm_compositor::Backing::Green,
                strength,
            ));
        }
        fm_model::KeyDespill::Blue { strength } => {
            compositor = compositor.with_despill(fm_compositor::Despill::new(
                fm_compositor::Backing::Blue,
                strength,
            ));
        }
    }
    layer.with_key_refinement(compositor)
}

const fn native_flatten_mode(mode: SceneFlattenMode) -> FlattenMode {
    match mode {
        SceneFlattenMode::Auto => FlattenMode::Auto,
        SceneFlattenMode::Precompose => FlattenMode::Precompose,
    }
}

fn native_flatten_limits(limits: NativeProjectLimits) -> FlattenLimits {
    FlattenLimits {
        max_depth: limits.max_reachable_scenes,
        max_scenes: limits.max_reachable_scenes,
        max_live_intermediates: limits.max_reachable_scenes,
        max_intermediate_bytes: limits.max_transient_rgba16f_bytes,
    }
}

fn native_plan_error(
    error: FlattenError,
    outputs: &BTreeMap<SourceId, SceneId>,
) -> NativeProjectPlanError {
    match error {
        FlattenError::SceneCycle { scene } => match outputs.get(&scene) {
            Some(&scene) => NativeProjectPlanError::SceneCycle { scene },
            None => NativeProjectPlanError::Flatten(FlattenError::SceneCycle { scene }),
        },
        FlattenError::Plan { scene, error } => match outputs.get(&scene) {
            Some(&scene) => NativeProjectPlanError::Composition { scene, error },
            None => NativeProjectPlanError::Flatten(FlattenError::Plan { scene, error }),
        },
        other => NativeProjectPlanError::Flatten(other),
    }
}

fn native_source_token(
    source: NativeSceneSource,
    outputs: &BTreeMap<SceneId, SourceId>,
    tokens: &mut BTreeMap<NativeSceneSource, SourceId>,
    next_source: &mut u64,
) -> Result<SourceId, NativeProjectPlanError> {
    if let Some(&token) = tokens.get(&source) {
        return Ok(token);
    }
    let token = if let NativeSceneSource::Scene(scene) = source {
        outputs
            .get(&scene)
            .copied()
            .ok_or(NativeProjectPlanError::MissingScene(scene))?
    } else {
        let token = SourceId::new(*next_source);
        *next_source = next_source
            .checked_add(1)
            .ok_or(NativeProjectPlanError::SourceTokenExhausted)?;
        token
    };
    tokens.insert(source, token);
    Ok(token)
}

fn native_composition_sources(
    composition: &CompositionPlan,
    token_sources: &BTreeMap<SourceId, NativeSceneSource>,
) -> Result<Vec<(SourceId, NativeSceneSource)>, NativeProjectPlanError> {
    let mut tokens = BTreeSet::new();
    for layer in composition.layers() {
        tokens.insert(layer.source());
        if let Some(fill) = layer.key_fill() {
            tokens.insert(fill.key_source);
        }
    }
    let mut sources = Vec::with_capacity(tokens.len());
    for token in tokens {
        let source = token_sources
            .get(&token)
            .copied()
            .ok_or(NativeProjectPlanError::MissingSource(token))?;
        sources.push((token, source));
    }
    Ok(sources)
}

fn native_scene_dependencies(
    sources: &[(SourceId, NativeSceneSource)],
    black_scene: Option<SceneId>,
) -> Vec<SceneId> {
    sources
        .iter()
        .filter_map(|(_, source)| match source {
            NativeSceneSource::Scene(scene) => Some(*scene),
            NativeSceneSource::Feed { .. } => black_scene,
            NativeSceneSource::Alias { source, .. } => match source {
                NativeAliasSource::Scene(scene) => Some(*scene),
                NativeAliasSource::Feed(_) => black_scene,
                NativeAliasSource::Leaf(_) => None,
            },
            NativeSceneSource::Leaf(_) => None,
        })
        .collect()
}

/// The compiled grades a native scene composition attaches to its layers
/// (SW-019): each layer's own grade, and the grade of a Scene input a layer
/// draws.
#[derive(Clone, Copy, Debug)]
pub(super) struct NativeSceneGrades<'a> {
    pub(super) layers: &'a BTreeMap<SceneLayerRef, Arc<CompiledGrade>>,
    /// Non-identity grades of Scene inputs only.
    pub(super) scene_inputs: &'a BTreeMap<InputId, Arc<CompiledGrade>>,
}

impl<'a> NativeSceneGrades<'a> {
    /// The grade of the Scene input `source` names, if it is one and graded.
    fn scene_input(self, source: SourceRef) -> Option<&'a Arc<CompiledGrade>> {
        match source {
            SourceRef::Input(input) => self.scene_inputs.get(&input),
            SourceRef::Scene(_) => None,
        }
    }

    /// Whether any layer of `model` (scene `id`) carries a grade.
    fn grades_scene(self, id: SceneId, model: &fm_model::Scene) -> bool {
        self.layers.keys().any(|target| target.scene == id)
            || model
                .layers
                .iter()
                .any(|layer| self.scene_input(layer.source).is_some())
    }
}

impl NativeScenePlan {
    /// The composition this frame draws: the static plan, or the scene
    /// recompiled in the pose the engine reports for the Scene input
    /// showing it (the Program input's pose first when several inputs
    /// show the scene in different poses) and with its layers' grades.
    fn frame_pose(&self, frame: &FrameResult) -> Option<fm_model::fm_animation::ClipState> {
        let candidates = frame
            .scenes
            .iter()
            .filter(|scene| self.inputs.contains(&scene.input))
            .filter(|scene| scene.frame.sample != fm_model::fm_animation::ClipState::Hold);
        candidates
            .clone()
            .find(|scene| scene.input == frame.program.primary)
            .or_else(|| candidates.clone().next())
            .map(|scene| scene.frame.sample)
    }

    /// Whether `frame` must recompile the scene instead of drawing its
    /// static flattened plan: a non-Hold pose or any scene/layer grade.
    pub(super) fn will_recompile(
        &self,
        frame: &FrameResult,
        grades: NativeSceneGrades<'_>,
    ) -> bool {
        grades.grades_scene(self.id, &self.model) || self.frame_pose(frame).is_some()
    }

    /// The scene's unflattened composition in the pose and grades this
    /// frame reports, or `None` when the static unflattened picture is
    /// what must be drawn.
    fn recompiled(
        &self,
        frame: &FrameResult,
        width: u32,
        height: u32,
        grades: NativeSceneGrades<'_>,
    ) -> Option<CompositionPlan> {
        let has_grades = grades.grades_scene(self.id, &self.model);
        let posed = match self.frame_pose(frame) {
            Some(sample) => scene_with_alias_layers(
                &self.model.posed(sample, width, height),
                &self.alias_layers,
            ),
            None if has_grades => {
                scene_with_alias_layers(&resolved_scene(&self.model), &self.alias_layers)
            }
            None => return None,
        };
        // Posing keeps every layer's source and only shrinks crops and
        // masks, and a grade changes no geometry, so the scene compiles
        // whenever the static one did; should it not, the frame shows the
        // static plan.
        native_scene_composition(
            self.id,
            &posed,
            &self.layer_tokens,
            &self.key_tokens,
            width,
            height,
            grades,
        )
        .ok()
    }

    #[cfg(test)]
    pub(super) fn frame_composition(
        &self,
        frame: &FrameResult,
        width: u32,
        height: u32,
        grades: NativeSceneGrades<'_>,
    ) -> std::borrow::Cow<'_, CompositionPlan> {
        if !self.will_recompile(frame, grades) {
            return std::borrow::Cow::Borrowed(&self.composition);
        }
        match self.recompiled(frame, width, height, grades) {
            Some(composition) => std::borrow::Cow::Owned(composition),
            None => std::borrow::Cow::Borrowed(&self.plain_composition),
        }
    }

    pub(super) fn scene_dependencies(&self) -> impl Iterator<Item = SceneId> + '_ {
        native_scene_dependencies(&self.sources, self.black_scene).into_iter()
    }

    /// Scene dependencies of the static flattened plan (hoisted Auto
    /// children removed when no fallback dependencies are needed).
    pub(super) fn flattened_dependencies(&self) -> std::slice::Iter<'_, SceneId> {
        self.flatten_dependencies.iter()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NativeSceneExecution {
    pub(super) roots: BTreeSet<SceneId>,
    pub(super) required: BTreeSet<SceneId>,
    pub(super) remaining_consumers: BTreeMap<SceneId, usize>,
    /// Scene dependencies each required scene actually consumes this frame:
    /// the flattened dependencies for a static draw, or the full planned
    /// dependencies when the scene recompiles for a pose or grade.
    pub(super) dependencies: BTreeMap<SceneId, Vec<SceneId>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct NativeStingerConfig {
    pub(super) media_input: InputId,
    pub(super) preload: bool,
    pub(super) cut_point_frames: u32,
    pub(super) audio_policy: ModelStingerAudioPolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeStingerFrameRequest {
    pub input: InputId,
    pub deadline: ClockTime,
}

/// Typed failures produced before any native device or decoder is opened.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeProjectPlanError {
    MissingInput(InputId),
    MissingScene(SceneId),
    InvalidStingerSlot(u8),
    SceneCycle {
        scene: SceneId,
    },
    AudioCycle {
        input: InputId,
    },
    AliasCycle {
        input: InputId,
    },
    TooManyReachableScenes {
        actual: usize,
        maximum: usize,
    },
    TooManyActiveLayers {
        actual: usize,
        maximum: usize,
    },
    TransientByteSizeOverflow {
        width: u32,
        height: u32,
        targets: usize,
    },
    TransientTargetCountOverflow,
    TransientBytesExceeded {
        required: u64,
        maximum: u64,
    },
    Scene {
        scene: SceneId,
        error: fm_compositor::SceneError,
    },
    Composition {
        scene: SceneId,
        error: PlanError,
    },
    SourceTokenExhausted,
    MissingSource(SourceId),
    Flatten(FlattenError),
}

impl fmt::Display for NativeProjectPlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingInput(input) => {
                write!(formatter, "native scene references missing input {input}")
            }
            Self::MissingScene(scene) => write!(formatter, "native scene {scene} is missing"),
            Self::InvalidStingerSlot(slot) => {
                write!(formatter, "native project has invalid Stinger slot {slot}")
            }
            Self::SceneCycle { scene } => {
                write!(formatter, "native scene dependency cycle reaches {scene}")
            }
            Self::AudioCycle { input } => {
                write!(formatter, "native scene audio cycle reaches input {input}")
            }
            Self::AliasCycle { input } => {
                write!(formatter, "native input alias cycle reaches input {input}")
            }
            Self::TooManyReachableScenes { actual, maximum } => write!(
                formatter,
                "native project has {actual} reachable scenes; maximum is {maximum}"
            ),
            Self::TooManyActiveLayers { actual, maximum } => write!(
                formatter,
                "native project has {actual} active reachable scene layers; maximum is {maximum}"
            ),
            Self::TransientByteSizeOverflow {
                width,
                height,
                targets,
            } => write!(
                formatter,
                "{targets} simultaneous native targets at {width}x{height} overflow the RGBA16F byte charge"
            ),
            Self::TransientTargetCountOverflow => {
                formatter.write_str("native transient target count overflowed")
            }
            Self::TransientBytesExceeded { required, maximum } => write!(
                formatter,
                "native transient RGBA16F bytes {required} exceed limit {maximum}"
            ),
            Self::Scene { scene, error } => {
                write!(formatter, "native scene {scene} is invalid: {error}")
            }
            Self::Composition { scene, error } => {
                write!(formatter, "native scene {scene} plan is invalid: {error}")
            }
            Self::SourceTokenExhausted => {
                formatter.write_str("native scene source tokens are exhausted")
            }
            Self::MissingSource(source) => {
                write!(
                    formatter,
                    "native scene source token {} is missing",
                    source.0
                )
            }
            Self::Flatten(error) => error.fmt(formatter),
        }
    }
}

impl Error for NativeProjectPlanError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Scene { error, .. } => Some(error),
            Self::Composition { error, .. } => Some(error),
            Self::Flatten(error) => Some(error),
            _ => None,
        }
    }
}

/// Immutable, bounded native realization plan for one canonical project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeProjectPlan {
    video_routes: BTreeMap<InputId, NativeVideoRoute>,
    audio: AudioPlanState,
    pub(super) stingers: BTreeMap<fm_switcher::StingerSlotId, NativeStingerConfig>,
    pub(super) frame_rate: FrameRate,
    pub(super) dimensions: VideoDimensions,
    program_outputs: Vec<OutputId>,
    pub(super) scenes: Vec<NativeScenePlan>,
    /// The synthetic black scene behind mix feeds, when the project has any
    /// (IN-025).
    black_scene: Option<SceneId>,
    /// Every Program/Preview feed input, including aliases of one, and the
    /// bus it shows (IN-025).
    feeds: BTreeMap<InputId, fm_model::MixFeed>,
    /// Every cropped alias and the concrete picture its crop selects (IN-024).
    alias_crops: BTreeMap<InputId, NativeAliasCrop>,
    /// Each alias input's own layer state (IN-024).
    alias_layers: BTreeMap<InputId, NativeAliasLayer>,
    peak_rgba16f_targets: usize,
    transient_rgba16f_bytes: u64,
    pub(super) grades: NativeProjectGrades,
    /// The bounds the plan was compiled under; live scene edits are
    /// rechecked against them ([`Self::refresh_scene_models`]).
    limits: NativeProjectLimits,
    /// The next unused source token, for leaf sources a live scene edit
    /// starts drawing.
    next_source: u64,
}

struct NativeSceneSeed {
    id: SceneId,
    output: SourceId,
    model: Arc<fm_model::Scene>,
    layer_tokens: Vec<SourceId>,
    key_tokens: Vec<Option<SourceId>>,
    inputs: Vec<InputId>,
    sources: Vec<(SourceId, NativeSceneSource)>,
    black_scene: Option<SceneId>,
    alias_layers: BTreeMap<InputId, NativeAliasLayer>,
    flatten_mode: SceneFlattenMode,
}

struct FlatUpdate {
    mode: SceneFlattenMode,
    composition: CompositionPlan,
    hoisted_layers: usize,
    hoisted_scenes: BTreeSet<SceneId>,
    sources: Vec<(SourceId, NativeSceneSource)>,
    dependencies: Vec<SceneId>,
}

impl NativeProjectPlan {
    /// Compiles all scene-input roots and their enabled dependencies without I/O.
    ///
    /// # Errors
    ///
    /// Returns typed missing-resource, cycle, scene-validation, or bound failures.
    #[allow(clippy::too_many_lines)]
    pub fn compile(
        project: &Project,
        limits: NativeProjectLimits,
    ) -> Result<Self, NativeProjectPlanError> {
        let inputs = project
            .inputs()
            .iter()
            .map(|input| (input.id, input))
            .collect::<BTreeMap<_, _>>();
        let scene_models = project
            .scenes()
            .iter()
            .map(|scene| (scene.id, scene))
            .collect::<BTreeMap<_, _>>();
        let dimensions = project.settings().video.dimensions;
        let mut feeds = BTreeMap::new();
        let mut alias_crops = BTreeMap::new();
        let mut alias_layers = BTreeMap::new();
        for input in project.inputs() {
            let resolved = resolve_alias_target(input.id, &inputs)?;
            if let InputKind::MixFeed(feed) = &resolved.concrete.kind {
                feeds.insert(input.id, *feed);
            }
            let full_crop = fm_model::CropRect::new(0, 0, dimensions.width(), dimensions.height());
            let crop = resolved.crop.unwrap_or(full_crop);
            if crop != full_crop
                || !resolved.effects.is_empty()
                || resolved.mask.is_some()
                || resolved.opacity != u8::MAX
            {
                let source = match &resolved.concrete.kind {
                    InputKind::Scene { scene_id, .. } => NativeAliasSource::Scene(*scene_id),
                    InputKind::MixFeed(feed) => NativeAliasSource::Feed(*feed),
                    _ => NativeAliasSource::Leaf(resolved.concrete.id),
                };
                alias_crops.entry(input.id).or_insert(NativeAliasCrop {
                    source,
                    crop: [crop.x, crop.y, crop.width, crop.height],
                    mask: resolved.mask,
                    opacity: resolved.opacity,
                });
            }
            if !resolved.effects.is_empty()
                || resolved.mask.is_some()
                || resolved.opacity != u8::MAX
            {
                alias_layers.insert(
                    input.id,
                    NativeAliasLayer {
                        effects: resolved.effects,
                        mask: resolved.mask,
                        opacity: resolved.opacity,
                    },
                );
            }
        }
        let black_scene = (!feeds.is_empty())
            .then(|| synthetic_black_scene_id(&scene_models))
            .transpose()?;
        let video_routes = project
            .inputs()
            .iter()
            .map(|input| {
                let route = match &input.kind {
                    InputKind::Alias { .. } => {
                        let concrete = resolve_alias_target(input.id, &inputs)?.concrete;
                        match &concrete.kind {
                            InputKind::Scene { scene_id, .. } => NativeVideoRoute::Scene(*scene_id),
                            InputKind::MixFeed(_) => NativeVideoRoute::Scene(
                                black_scene
                                    .ok_or(NativeProjectPlanError::MissingInput(input.id))?,
                            ),
                            _ => NativeVideoRoute::Leaf(concrete.id),
                        }
                    }
                    InputKind::Scene { scene_id, .. } => NativeVideoRoute::Scene(*scene_id),
                    InputKind::MixFeed(_) => NativeVideoRoute::Scene(
                        black_scene.ok_or(NativeProjectPlanError::MissingInput(input.id))?,
                    ),
                    _ => NativeVideoRoute::Leaf(input.id),
                };
                Ok((input.id, route))
            })
            .collect::<Result<BTreeMap<_, _>, NativeProjectPlanError>>()?;

        let mut order = Vec::new();
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let roots = video_routes
            .values()
            .filter_map(|route| match route {
                NativeVideoRoute::Scene(scene) if Some(*scene) != black_scene => Some(*scene),
                NativeVideoRoute::Scene(_) | NativeVideoRoute::Leaf(_) => None,
            })
            .collect::<BTreeSet<_>>();
        for root in roots {
            visit_native_scene(
                root,
                &inputs,
                &scene_models,
                &mut visiting,
                &mut visited,
                &mut order,
            )?;
        }
        let reachable_scenes = order
            .len()
            .saturating_add(usize::from(black_scene.is_some()));
        if reachable_scenes > limits.max_reachable_scenes {
            return Err(NativeProjectPlanError::TooManyReachableScenes {
                actual: reachable_scenes,
                maximum: limits.max_reachable_scenes,
            });
        }
        let active_layers = order.iter().try_fold(0_usize, |total, scene_id| {
            let scene = scene_models
                .get(scene_id)
                .ok_or(NativeProjectPlanError::MissingScene(*scene_id))?;
            total
                .checked_add(scene.layers.iter().filter(|layer| layer.enabled).count())
                .ok_or(NativeProjectPlanError::TooManyActiveLayers {
                    actual: usize::MAX,
                    maximum: limits.max_total_active_layers,
                })
        })?;
        if active_layers > limits.max_total_active_layers {
            return Err(NativeProjectPlanError::TooManyActiveLayers {
                actual: active_layers,
                maximum: limits.max_total_active_layers,
            });
        }

        let dimensions = project.settings().video.dimensions;
        let mut next_source = 0_u64;
        let mut scene_outputs = BTreeMap::new();
        let mut output_to_scene = BTreeMap::new();
        for scene_id in order.iter().copied().chain(black_scene.iter().copied()) {
            let output = SourceId::new(next_source);
            next_source = next_source
                .checked_add(1)
                .ok_or(NativeProjectPlanError::SourceTokenExhausted)?;
            scene_outputs.insert(scene_id, output);
            output_to_scene.insert(output, scene_id);
        }
        let mut seeds = Vec::with_capacity(reachable_scenes);
        for scene_id in &order {
            let model = scene_models
                .get(scene_id)
                .ok_or(NativeProjectPlanError::MissingScene(*scene_id))?;
            let mut tokens = BTreeMap::new();
            let mut layer_tokens = Vec::with_capacity(model.layers.len());
            let mut key_tokens = Vec::with_capacity(model.layers.len());
            for (layer_index, layer) in model.layers.iter().enumerate() {
                let (source_width, source_height) = layer
                    .crop
                    .map_or((dimensions.width(), dimensions.height()), |crop| {
                        (crop.width, crop.height)
                    });
                if layer.mask.is_some_and(|mask| {
                    mask.width == 0
                        || mask.height == 0
                        || mask
                            .x
                            .checked_add(mask.width)
                            .is_none_or(|right| right > source_width)
                        || mask
                            .y
                            .checked_add(mask.height)
                            .is_none_or(|bottom| bottom > source_height)
                }) {
                    return Err(NativeProjectPlanError::Composition {
                        scene: *scene_id,
                        error: PlanError::InvalidMask { layer: layer_index },
                    });
                }
                let token = if layer.enabled {
                    let source = resolve_scene_source(layer.source, &inputs, &scene_models)?;
                    native_source_token(source, &scene_outputs, &mut tokens, &mut next_source)?
                } else {
                    SourceId::new(0)
                };
                layer_tokens.push(token);
                // A key/fill key's input (SW-008, Protocol 2.194) binds
                // like a layer source: a leaf, a nested Scene input, or an
                // alias. One that is missing or draws no picture leaves the
                // layer undrawn.
                let key_source = layer
                    .key
                    .and_then(fm_model::LayerKey::key_input)
                    .filter(|_| layer.enabled)
                    .and_then(|input| {
                        resolve_scene_source(SourceRef::Input(input), &inputs, &scene_models).ok()
                    })
                    .filter(|source| {
                        matches!(
                            source,
                            NativeSceneSource::Leaf(_)
                                | NativeSceneSource::Alias { .. }
                                | NativeSceneSource::Scene(_)
                        )
                    });
                let key_token = match key_source {
                    Some(source) => Some(native_source_token(
                        source,
                        &scene_outputs,
                        &mut tokens,
                        &mut next_source,
                    )?),
                    None => None,
                };
                key_tokens.push(key_token);
            }
            seeds.push(NativeSceneSeed {
                id: *scene_id,
                output: scene_outputs
                    .get(scene_id)
                    .copied()
                    .ok_or(NativeProjectPlanError::MissingScene(*scene_id))?,
                model: Arc::new((*model).clone()),
                layer_tokens,
                key_tokens,
                inputs: video_routes
                    .iter()
                    .filter(|(_, route)| **route == NativeVideoRoute::Scene(*scene_id))
                    .map(|(input, _)| *input)
                    .collect(),
                sources: tokens
                    .into_iter()
                    .map(|(source, token)| (token, source))
                    .collect(),
                black_scene,
                alias_layers: alias_layers.clone(),
                flatten_mode: project.scene_flatten_mode(*scene_id),
            });
        }
        if let Some(black_id) = black_scene {
            let model = fm_model::Scene {
                id: black_id,
                name: "Feed black".into(),
                background: fm_model::Rgba8::OPAQUE_BLACK,
                layers: Vec::new(),
                animation: fm_model::SceneAnimation::default(),
            };
            seeds.insert(
                0,
                NativeSceneSeed {
                    id: black_id,
                    output: scene_outputs
                        .get(&black_id)
                        .copied()
                        .ok_or(NativeProjectPlanError::MissingScene(black_id))?,
                    model: Arc::new(model),
                    layer_tokens: Vec::new(),
                    key_tokens: Vec::new(),
                    inputs: video_routes
                        .iter()
                        .filter(|(_, route)| **route == NativeVideoRoute::Scene(black_id))
                        .map(|(input, _)| *input)
                        .collect(),
                    sources: Vec::new(),
                    black_scene: None,
                    alias_layers: BTreeMap::new(),
                    flatten_mode: project.scene_flatten_mode(black_id),
                },
            );
        }

        // Map each native scene into the compositor's flatten planner with
        // its authored mode. Source tokens are chosen so a layer drawing a
        // nested scene uses that scene's output token; hoisted layers reuse
        // the nested scene layer's own source token.
        let mut token_sources = BTreeMap::new();
        for seed in &seeds {
            for (token, source) in &seed.sources {
                token_sources.insert(*token, *source);
            }
        }
        for seed in &seeds {
            token_sources.insert(seed.output, NativeSceneSource::Scene(seed.id));
        }
        let mut graph = SceneGraph::new();
        for seed in &seeds {
            let built = native_scene_build(
                seed.id,
                &scene_with_alias_layers(&resolved_scene(&seed.model), &seed.alias_layers),
                &seed.layer_tokens,
                &seed.key_tokens,
                dimensions.width(),
                dimensions.height(),
                NativeSceneGrades {
                    layers: &BTreeMap::new(),
                    scene_inputs: &BTreeMap::new(),
                },
            )?;
            graph
                .insert_with_mode(seed.output, built, native_flatten_mode(seed.flatten_mode))
                .map_err(NativeProjectPlanError::Flatten)?;
        }
        let flatten_limits = native_flatten_limits(limits);
        let mut scenes = Vec::with_capacity(seeds.len());
        for seed in seeds {
            let flattened =
                plan_flatten(&graph, seed.output, OutputTarget::Program, flatten_limits)
                    .map_err(|error| native_plan_error(error, &output_to_scene))?;
            let composition = flattened.scene_plan(seed.output).cloned().ok_or(
                NativeProjectPlanError::Flatten(FlattenError::UnknownScene(seed.output)),
            )?;
            let hoisted = flattened
                .hoisted()
                .iter()
                .filter(|hoisted| hoisted.consumer == seed.output)
                .collect::<Vec<_>>();
            let hoisted_layers = hoisted.len();
            let hoisted_scenes = hoisted
                .iter()
                .filter_map(|hoisted| output_to_scene.get(&hoisted.bypassed).copied())
                .collect::<BTreeSet<_>>();
            let (plain_composition, flatten_sources, flatten_dependencies) = if hoisted_layers == 0
            {
                let dependencies = native_scene_dependencies(&seed.sources, seed.black_scene);
                (composition.clone(), seed.sources.clone(), dependencies)
            } else {
                let sources = native_composition_sources(&composition, &token_sources)?;
                let dependencies = native_scene_dependencies(&sources, seed.black_scene);
                let plain = native_scene_composition(
                    seed.id,
                    &scene_with_alias_layers(&resolved_scene(&seed.model), &seed.alias_layers),
                    &seed.layer_tokens,
                    &seed.key_tokens,
                    dimensions.width(),
                    dimensions.height(),
                    NativeSceneGrades {
                        layers: &BTreeMap::new(),
                        scene_inputs: &BTreeMap::new(),
                    },
                )?;
                (plain, sources, dependencies)
            };
            scenes.push(NativeScenePlan {
                id: seed.id,
                output: seed.output,
                composition,
                model: Arc::clone(&seed.model),
                followed: seed.model,
                layer_tokens: seed.layer_tokens,
                key_tokens: seed.key_tokens,
                inputs: seed.inputs,
                sources: seed.sources,
                black_scene: seed.black_scene,
                rejected: None,
                alias_layers: seed.alias_layers,
                flatten_mode: seed.flatten_mode,
                hoisted_layers,
                hoisted_scenes,
                plain_composition,
                flatten_sources,
                flatten_dependencies,
            });
        }

        let stinger_routes = project
            .stingers()
            .iter()
            .filter_map(|config| video_routes.get(&config.media_input).copied())
            .collect::<Vec<_>>();
        let program_outputs = project
            .outputs()
            .iter()
            .map(|output| output.id)
            .collect::<Vec<_>>();
        let peak_rgba16f_targets = maximum_native_execution_peak(
            &video_routes,
            &stinger_routes,
            &scenes,
            program_outputs.len().max(1),
        )?;
        let frame_bytes = u64::from(dimensions.width())
            .checked_mul(u64::from(dimensions.height()))
            .and_then(|pixels| pixels.checked_mul(RGBA16_FLOAT_BYTES_PER_PIXEL))
            .ok_or(NativeProjectPlanError::TransientByteSizeOverflow {
                width: dimensions.width(),
                height: dimensions.height(),
                targets: peak_rgba16f_targets,
            })?;
        let target_count = u64::try_from(peak_rgba16f_targets)
            .map_err(|_| NativeProjectPlanError::TransientTargetCountOverflow)?;
        let transient_rgba16f_bytes = frame_bytes.checked_mul(target_count).ok_or(
            NativeProjectPlanError::TransientByteSizeOverflow {
                width: dimensions.width(),
                height: dimensions.height(),
                targets: peak_rgba16f_targets,
            },
        )?;
        if transient_rgba16f_bytes > limits.max_transient_rgba16f_bytes {
            return Err(NativeProjectPlanError::TransientBytesExceeded {
                required: transient_rgba16f_bytes,
                maximum: limits.max_transient_rgba16f_bytes,
            });
        }

        let audio = AudioPlanState::from_project(project)?;
        let stingers = project
            .stingers()
            .iter()
            .map(|config| {
                fm_switcher::StingerSlotId::new(config.slot.number())
                    .map(|slot| {
                        (
                            slot,
                            NativeStingerConfig {
                                media_input: config.media_input,
                                preload: config.preload,
                                cut_point_frames: config.cut_point_frames,
                                audio_policy: config.audio_policy,
                            },
                        )
                    })
                    .ok_or(NativeProjectPlanError::InvalidStingerSlot(
                        config.slot.number(),
                    ))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        Ok(Self {
            video_routes,
            black_scene,
            feeds,
            alias_crops,
            alias_layers,
            audio,
            stingers,
            frame_rate: project.settings().frame_rate,
            dimensions,
            program_outputs,
            scenes,
            peak_rgba16f_targets,
            transient_rgba16f_bytes,
            grades: NativeProjectGrades::default(),
            limits,
            next_source,
        })
    }

    /// The prepared grades every project render applies.
    #[must_use]
    pub const fn grades(&self) -> &NativeProjectGrades {
        &self.grades
    }

    /// Replaces the prepared grades every project render applies.
    pub fn set_grades(&mut self, mut grades: NativeProjectGrades) {
        grades.scene_inputs.retain(|input, _| {
            matches!(
                self.video_routes.get(input),
                Some(NativeVideoRoute::Scene(_))
            )
        });
        self.grades = grades;
    }

    #[must_use]
    pub fn video_route(&self, input: InputId) -> Option<NativeVideoRoute> {
        self.video_routes.get(&input).copied()
    }

    /// The bus `input` re-enters as a one-frame feed, when it is one or an
    /// alias of one (IN-025).
    #[must_use]
    pub fn feed(&self, input: InputId) -> Option<fm_model::MixFeed> {
        self.feeds.get(&input).copied()
    }

    /// Whether any input re-enters a committed bus.
    #[must_use]
    pub fn has_feeds(&self) -> bool {
        !self.feeds.is_empty()
    }

    /// Whether any input re-enters `feed`'s committed bus.
    #[must_use]
    pub fn has_feed(&self, feed: fm_model::MixFeed) -> bool {
        self.feeds.values().any(|candidate| *candidate == feed)
    }

    pub(super) fn alias_crop(&self, input: InputId) -> Option<NativeAliasCrop> {
        self.alias_crops.get(&input).copied()
    }

    pub(super) fn alias_layer(&self, input: InputId) -> &NativeAliasLayer {
        static EMPTY: NativeAliasLayer = NativeAliasLayer {
            effects: Vec::new(),
            mask: None,
            opacity: u8::MAX,
        };
        self.alias_layers.get(&input).unwrap_or(&EMPTY)
    }

    /// The crop a cropped alias applies, in project pixels (IN-024).
    #[must_use]
    pub fn alias_crop_rect(&self, input: InputId) -> Option<fm_model::CropRect> {
        self.alias_crops.get(&input).map(|alias| {
            fm_model::CropRect::new(alias.crop[0], alias.crop[1], alias.crop[2], alias.crop[3])
        })
    }

    /// The project video dimensions the plan composes at.
    #[must_use]
    pub const fn dimensions(&self) -> VideoDimensions {
        self.dimensions
    }

    #[must_use]
    pub fn audio_route(&self, input: InputId) -> Option<NativeAudioRoute> {
        self.audio.audio_route(input)
    }

    /// A legacy project audio bus's Program gain through the bus send graph.
    #[must_use]
    pub fn audio_bus_gain(&self, bus: BusId) -> u64 {
        self.audio.audio_bus_gain(bus)
    }

    /// A project output's Program gain through its legacy `audio_source` bus,
    /// or `None` when that bus is not part of the project bus graph.
    #[must_use]
    pub fn output_audio_gain(&self, output: OutputId) -> Option<u64> {
        self.audio.output_audio_gain(output)
    }

    #[must_use]
    pub fn audio_strip(&self, input: InputId) -> Option<InputAudioStripState> {
        self.audio.audio_strip(input)
    }

    /// The group `input`'s strip belongs to (AU-001).
    #[must_use]
    pub fn audio_group(&self, input: InputId) -> Option<fm_model::AudioGroupNumber> {
        self.audio.audio_group(input)
    }

    /// Group `group`'s fader in millidB and mute (AU-001).
    #[must_use]
    pub const fn audio_group_level(&self, group: fm_model::AudioGroupNumber) -> (i32, bool) {
        self.audio.audio_group_level(group)
    }

    /// Moves `input`'s strip into `group`, or out of every group.
    ///
    /// # Errors
    ///
    /// Returns a missing-route error for an input without a strip.
    pub fn set_input_audio_group(
        &mut self,
        input: InputId,
        group: Option<fm_model::AudioGroupNumber>,
    ) -> Result<(), NativeMasterError> {
        self.audio.set_input_audio_group(input, group)
    }

    /// Records group `group`'s fader and mute.
    pub const fn set_audio_group_level(
        &mut self,
        group: fm_model::AudioGroupNumber,
        gain_millidb: i32,
        muted: bool,
    ) {
        self.audio.set_audio_group_level(group, gain_millidb, muted);
    }

    /// Records aux bus `bus`'s fader and mute (AU-002).
    pub const fn set_aux_bus_level(
        &mut self,
        bus: fm_model::AuxBusNumber,
        gain_millidb: i32,
        muted: bool,
    ) {
        self.audio.set_aux_bus_level(bus, gain_millidb, muted);
    }

    /// Records aux bus `bus`'s DSP chain (AU-002).
    pub fn set_aux_bus_dsp(
        &mut self,
        bus: fm_model::AuxBusNumber,
        dsp: fm_types::strip_dsp::StripDsp,
    ) {
        self.audio.set_aux_bus_dsp(bus, dsp);
    }

    /// The aux bus's DSP chain (AU-002).
    #[must_use]
    pub fn aux_bus_dsp(&self, bus: fm_model::AuxBusNumber) -> fm_types::strip_dsp::StripDsp {
        self.audio.aux_bus_dsp(bus)
    }

    /// The aux bus `output` hears, or `None` for Master (AU-002).
    #[must_use]
    pub fn output_aux_bus(&self, output: OutputId) -> Option<fm_model::AuxBusNumber> {
        self.audio.output_aux_bus(output)
    }

    /// Makes `output` hear aux bus `bus`, or Master for `None` (AU-002).
    pub fn set_output_aux_bus(&mut self, output: OutputId, bus: Option<fm_model::AuxBusNumber>) {
        self.audio.set_output_aux_bus(output, bus);
    }

    /// The input `output`'s aux feed leaves out, or `None` (AU-002).
    #[must_use]
    pub fn output_mix_minus(&self, output: OutputId) -> Option<InputId> {
        self.audio.output_mix_minus(output)
    }

    /// Every output's mix-minus feed, ascending (AU-002).
    #[must_use]
    pub const fn output_mix_minus_map(&self) -> &BTreeMap<OutputId, InputId> {
        self.audio.output_mix_minus_map()
    }

    /// Makes `output`'s aux feed leave `input` out, or nothing for `None`
    /// (AU-002).
    pub fn set_output_mix_minus(&mut self, output: OutputId, input: Option<InputId>) {
        self.audio.set_output_mix_minus(output, input);
    }

    /// Every aux bus's mixer state, bus A first (AU-002).
    pub(super) fn native_aux_states(&self) -> Result<Vec<(MixBus, GroupState)>, NativeMasterError> {
        self.audio.native_aux_states()
    }

    /// Records group `group`'s solo.
    pub const fn set_audio_group_solo(&mut self, group: fm_model::AudioGroupNumber, soloed: bool) {
        self.audio.set_audio_group_solo(group, soloed);
    }

    /// Records group `group`'s parent group.
    pub const fn set_audio_group_parent(
        &mut self,
        group: fm_model::AudioGroupNumber,
        parent: Option<fm_model::AudioGroupNumber>,
    ) {
        self.audio.set_audio_group_parent(group, parent);
    }

    /// Records the solo mode.
    pub const fn set_audio_solo_mode(&mut self, mode: fm_model::AudioSoloMode) {
        self.audio.set_audio_solo_mode(mode);
    }

    /// The solo mode (AU-001).
    #[must_use]
    pub const fn audio_solo_mode(&self) -> fm_model::AudioSoloMode {
        self.audio.audio_solo_mode()
    }

    /// `input`'s strip DSP chain (AU-005); the default chain for a strip
    /// without one.
    #[must_use]
    pub fn audio_dsp(&self, input: InputId) -> fm_types::strip_dsp::StripDsp {
        self.audio.audio_dsp(input)
    }

    /// The Master bus DSP chain (AU-005).
    #[must_use]
    pub const fn master_audio_dsp(&self) -> &fm_types::strip_dsp::StripDsp {
        self.audio.master_audio_dsp()
    }

    /// Records the DSP chain `target` names (AU-005).
    ///
    /// # Errors
    ///
    /// Returns a missing-route error for an input without a strip.
    pub fn set_audio_dsp(
        &mut self,
        target: fm_types::strip_dsp::StripDspTarget,
        chain: fm_types::strip_dsp::StripDsp,
    ) -> Result<(), NativeMasterError> {
        self.audio.set_audio_dsp(target, chain)
    }

    /// Applies every strip's DSP chain and, when `master`, the Master chain
    /// to `mixer` (AU-005). Strips the mixer does not carry are skipped.
    ///
    /// # Errors
    ///
    /// Returns the mixer's refusal of an out-of-range chain; callers apply
    /// this to a scratch clone.
    pub(super) fn apply_audio_dsp(
        &self,
        mixer: &mut MasterMixer,
        master: bool,
    ) -> Result<(), NativeMasterError> {
        self.audio.apply_audio_dsp(mixer, master)
    }

    /// Group `group`'s solo and parent group (AU-001).
    #[must_use]
    pub const fn audio_group_topology(
        &self,
        group: fm_model::AudioGroupNumber,
    ) -> (bool, Option<fm_model::AudioGroupNumber>) {
        self.audio.audio_group_topology(group)
    }

    /// Applies every group's solo and parent and the solo mode to `mixer`.
    ///
    /// # Errors
    ///
    /// Returns the mixer's refusal of a cyclic parent; `mixer` may then hold
    /// a partial topology, so callers apply this to a scratch clone.
    pub(super) fn apply_group_topology(
        &self,
        mixer: &mut MasterMixer,
    ) -> Result<(), NativeMasterError> {
        self.audio.apply_group_topology(mixer)
    }

    /// Every group's mixer state, group 1 first.
    pub(super) fn native_group_states(
        &self,
    ) -> Result<Vec<(MixerGroup, GroupState)>, NativeMasterError> {
        self.audio.native_group_states()
    }

    /// Updates the exact-current strip controls used by subsequent native planning.
    ///
    /// # Errors
    ///
    /// Returns a missing-route error for an invalid input.
    pub fn set_input_audio_strip(
        &mut self,
        input: InputId,
        state: InputAudioStripState,
    ) -> Result<(), NativeMasterError> {
        self.audio.set_input_audio_strip(input, state)
    }

    pub(super) fn audio_routes(&self) -> &BTreeMap<InputId, NativeAudioRoute> {
        self.audio.audio_routes()
    }

    pub(super) fn audio_strips(&self) -> &BTreeMap<InputId, InputAudioStripState> {
        self.audio.audio_strips()
    }

    pub(super) fn output_aux_buses(&self) -> &BTreeMap<OutputId, fm_model::AuxBusNumber> {
        self.audio.output_aux_buses()
    }

    #[cfg(test)]
    pub(super) fn audio_strips_mut(&mut self) -> &mut BTreeMap<InputId, InputAudioStripState> {
        self.audio.audio_strips_mut()
    }

    pub(super) fn stinger(&self, slot: fm_switcher::StingerSlotId) -> Option<NativeStingerConfig> {
        self.stingers.get(&slot).copied()
    }

    /// Resolves the clip-local media deadline required by an authoritative
    /// projected Stinger frame.
    ///
    /// # Errors
    ///
    /// Returns a typed project-plan or clip-deadline failure.
    pub fn stinger_frame_request(
        &self,
        frame: &FrameResult,
    ) -> Result<Option<NativeStingerFrameRequest>, NativeSourceRenderError> {
        let NativeProjectMixPlan::Stinger(plan) = native_project_mix_plan(self, frame.program)?
        else {
            return Ok(None);
        };
        Ok(Some(NativeStingerFrameRequest {
            input: plan.media,
            deadline: stinger_frame_deadline(self.frame_rate, plan.frame.frame_index())?,
        }))
    }

    #[must_use]
    pub fn scene_order(&self) -> impl ExactSizeIterator<Item = SceneId> + '_ {
        self.scenes.iter().map(|scene| scene.id)
    }

    /// Follows live scene layer and animation edits (SW-006): every scene
    /// whose `current` model differs from the followed one is recompiled
    /// with it, its layers bound to the scene's source tokens.
    ///
    /// A layer that starts drawing a leaf input the scene was not planned
    /// with (a layer added or enabled with a new source) is bound to a new
    /// token: every leaf input of the show plays for the whole run (any of
    /// them may be cut to Program), so the binding needs no I/O and is
    /// drawn on the next frame. A layer that starts drawing a nested scene
    /// the scene was not planned with (directly or through a Scene input)
    /// stays undrawn until the next start: the plan fixes the scene render
    /// order and the GPU target budget when it is compiled. A refreshed
    /// scene that would take the plan past its active-layer bound
    /// ([`NativeProjectLimits::max_total_active_layers`], every planned
    /// scene's drawn layers together) is not followed: it keeps its last
    /// followed composition until an edit brings it back within the bound.
    /// A declined model is remembered with the budget it was checked
    /// against and only re-evaluated once the scene's model or the other
    /// scenes' drawn layers change. Returns whether any scene changed.
    #[allow(clippy::too_many_lines)]
    pub fn refresh_scene_models(
        &mut self,
        current: impl Fn(SceneId) -> Option<Arc<fm_model::Scene>>,
    ) -> bool {
        let mut changed = false;
        let mut refreshed_scenes = BTreeSet::new();
        let width = self.dimensions.width();
        let height = self.dimensions.height();
        for index in 0..self.scenes.len() {
            let plan = &self.scenes[index];
            let Some(model) = current(plan.id) else {
                continue;
            };
            if Arc::ptr_eq(&model, &plan.followed) || *model == *plan.followed {
                continue;
            }
            let enabled =
                |model: &fm_model::Scene| model.layers.iter().filter(|layer| layer.enabled).count();
            let others = self
                .scenes
                .iter()
                .enumerate()
                .filter(|(other, _)| *other != index)
                .map(|(_, scene)| enabled(&scene.model))
                .sum::<usize>();
            if plan.rejected.as_ref().is_some_and(|(rejected, budget)| {
                *budget == others && (Arc::ptr_eq(&model, rejected) || *model == **rejected)
            }) {
                continue;
            }
            #[cfg(test)]
            SCENE_REFRESH_REBUILDS.with(|count| count.set(count.get() + 1));
            let mut next_source = self.next_source;
            let mut bound = Vec::new();
            let mut tokens = Vec::with_capacity(model.layers.len());
            for layer in &model.layers {
                if !layer.enabled {
                    tokens.push(Some(SourceId::new(0)));
                    continue;
                }
                let source = match layer.source {
                    SourceRef::Input(input) => {
                        if let Some(alias) = self.alias_crops.get(&input) {
                            NativeSceneSource::Alias {
                                input,
                                source: alias.source,
                                crop: alias.crop,
                            }
                        } else if let Some(feed) = self.feeds.get(&input) {
                            NativeSceneSource::Feed { input, feed: *feed }
                        } else {
                            match self.video_routes.get(&input) {
                                Some(NativeVideoRoute::Scene(scene)) => {
                                    NativeSceneSource::Scene(*scene)
                                }
                                Some(NativeVideoRoute::Leaf(leaf)) => {
                                    NativeSceneSource::Leaf(*leaf)
                                }
                                None => {
                                    tokens.push(None);
                                    continue;
                                }
                            }
                        }
                    }
                    SourceRef::Scene(scene) => NativeSceneSource::Scene(scene),
                };
                let known = plan
                    .sources
                    .iter()
                    .chain(&bound)
                    .find(|(_, candidate)| *candidate == source)
                    .map(|(token, _)| *token);
                let token = match (known, source) {
                    (Some(token), _) => Some(token),
                    (
                        None,
                        NativeSceneSource::Leaf(_)
                        | NativeSceneSource::Feed { .. }
                        | NativeSceneSource::Alias { .. },
                    ) => next_source.checked_add(1).map(|after| {
                        let token = SourceId::new(next_source);
                        next_source = after;
                        bound.push((token, source));
                        token
                    }),
                    (None, NativeSceneSource::Scene(scene)) if Some(scene) == self.black_scene => {
                        next_source.checked_add(1).map(|after| {
                            let token = SourceId::new(next_source);
                            next_source = after;
                            bound.push((token, source));
                            token
                        })
                    }
                    (None, NativeSceneSource::Scene(_)) => None,
                };
                tokens.push(token);
            }
            // A layer without a source token is drawn disabled, never with
            // another source's token.
            let drawn = if tokens.iter().all(Option::is_some) {
                Arc::clone(&model)
            } else {
                let mut drawn = (*model).clone();
                for (layer, token) in drawn.layers.iter_mut().zip(&tokens) {
                    if token.is_none() {
                        layer.enabled = false;
                    }
                }
                Arc::new(drawn)
            };
            if others.saturating_add(enabled(&drawn)) > self.limits.max_total_active_layers {
                self.scenes[index].rejected = Some((model, others));
                continue;
            }
            let tokens: Vec<SourceId> = tokens
                .into_iter()
                .map(|token| token.unwrap_or(SourceId::new(0)))
                .collect();
            // A key/fill key's input (SW-008, Protocol 2.194) binds like a
            // layer source. A leaf or alias it did not plan takes a new
            // token; a nested scene must already be in the scene's planned
            // sources, so its render order and budget hold (a newly named
            // scene leaves the layer undrawn until the next start).
            let mut key_tokens = Vec::with_capacity(drawn.layers.len());
            for layer in &drawn.layers {
                let key_input = layer
                    .key
                    .and_then(fm_model::LayerKey::key_input)
                    .filter(|_| layer.enabled);
                let source = key_input.and_then(|input| {
                    if let Some(alias) = self.alias_crops.get(&input) {
                        Some(NativeSceneSource::Alias {
                            input,
                            source: alias.source,
                            crop: alias.crop,
                        })
                    } else if self.feeds.contains_key(&input) {
                        None
                    } else {
                        match self.video_routes.get(&input) {
                            Some(NativeVideoRoute::Leaf(leaf)) => {
                                Some(NativeSceneSource::Leaf(*leaf))
                            }
                            Some(NativeVideoRoute::Scene(scene)) => {
                                Some(NativeSceneSource::Scene(*scene))
                            }
                            None => None,
                        }
                    }
                });
                let Some(source) = source else {
                    key_tokens.push(None);
                    continue;
                };
                let known = plan
                    .sources
                    .iter()
                    .chain(&bound)
                    .find(|(_, candidate)| *candidate == source)
                    .map(|(token, _)| *token);
                let token = match (known, source) {
                    (Some(token), _) => Some(token),
                    (
                        None,
                        NativeSceneSource::Leaf(_)
                        | NativeSceneSource::Alias {
                            source: NativeAliasSource::Leaf(_) | NativeAliasSource::Feed(_),
                            ..
                        },
                    ) => next_source.checked_add(1).map(|after| {
                        let token = SourceId::new(next_source);
                        next_source = after;
                        bound.push((token, source));
                        token
                    }),
                    (
                        None,
                        NativeSceneSource::Scene(_)
                        | NativeSceneSource::Alias {
                            source: NativeAliasSource::Scene(_),
                            ..
                        }
                        | NativeSceneSource::Feed { .. },
                    ) => None,
                };
                key_tokens.push(token);
            }
            let alias_layers = self.alias_layers.clone();
            let Ok(composition) = native_scene_composition(
                plan.id,
                &scene_with_alias_layers(&resolved_scene(&drawn), &alias_layers),
                &tokens,
                &key_tokens,
                width,
                height,
                NativeSceneGrades {
                    layers: &BTreeMap::new(),
                    scene_inputs: &BTreeMap::new(),
                },
            ) else {
                self.scenes[index].rejected = Some((model, others));
                continue;
            };
            let plan = &mut self.scenes[index];
            plan.rejected = None;
            // Leaf sources no layer draws any more are released; nested
            // scenes stay, so the planned render order and budget hold.
            plan.sources.retain(|(token, source)| {
                matches!(source, NativeSceneSource::Scene(_))
                    || drawn
                        .layers
                        .iter()
                        .zip(&tokens)
                        .any(|(layer, drawn_token)| layer.enabled && drawn_token == token)
                    || key_tokens.contains(&Some(*token))
            });
            plan.sources.extend(bound);
            plan.model = drawn;
            plan.followed = model;
            plan.layer_tokens = tokens;
            plan.key_tokens = key_tokens;
            plan.plain_composition = composition.clone();
            plan.composition = composition;
            // A live model refresh rebuilds the unhoisted scene plan; the
            // child scenes stay in `sources` and the planned render order.
            plan.hoisted_layers = 0;
            plan.hoisted_scenes.clear();
            plan.flatten_sources = plan.sources.clone();
            plan.flatten_dependencies = plan.scene_dependencies().collect();
            refreshed_scenes.insert(plan.id);
            self.next_source = next_source;
            changed = true;
        }
        if !refreshed_scenes.is_empty() {
            // A parent whose flattened plan hoisted a refreshed scene must
            // stop drawing the hoisted copy and read the child's output.
            for plan in &mut self.scenes {
                if plan
                    .hoisted_scenes
                    .iter()
                    .any(|scene| refreshed_scenes.contains(scene))
                {
                    plan.composition = plan.plain_composition.clone();
                    plan.hoisted_layers = 0;
                    plan.hoisted_scenes.clear();
                    plan.flatten_sources = plan.sources.clone();
                    plan.flatten_dependencies = plan.scene_dependencies().collect();
                    changed = true;
                }
            }
        }
        changed
    }

    /// Re-plans every scene's static flattened composition for the current
    /// authored flatten modes (SW-018), following live mode edits. Returns
    /// whether any planned mode changed.
    ///
    /// The unflattened compositions stay as authored; a changed mode only
    /// selects whether a nested `auto` layer may hoist or a `precompose`
    /// boundary keeps the child output. If a changed graph cannot be
    /// planned within the plan's bounds, every scene falls back to its
    /// unflattened static composition until a mode edit is reconcilable.
    #[allow(clippy::too_many_lines)] // re-plans every scene's graph in one pass
    pub fn refresh_scene_flatten_modes(
        &mut self,
        current: impl Fn(SceneId) -> SceneFlattenMode,
    ) -> bool {
        let modes = self
            .scenes
            .iter()
            .map(|scene| (scene.id, current(scene.id)))
            .collect::<Vec<_>>();
        if self
            .scenes
            .iter()
            .zip(&modes)
            .all(|(scene, (_, mode))| scene.flatten_mode == *mode)
        {
            return false;
        }
        let update = || -> Option<Vec<FlatUpdate>> {
            let dimensions = self.dimensions;
            let mut token_sources = BTreeMap::new();
            for scene in &self.scenes {
                for (token, source) in &scene.sources {
                    token_sources.insert(*token, *source);
                }
            }
            for scene in &self.scenes {
                token_sources.insert(scene.output, NativeSceneSource::Scene(scene.id));
            }
            let output_to_scene = self
                .scenes
                .iter()
                .map(|scene| (scene.output, scene.id))
                .collect::<BTreeMap<_, _>>();
            let mut graph = SceneGraph::new();
            for (scene, (_, mode)) in self.scenes.iter().zip(&modes) {
                let built = native_scene_build(
                    scene.id,
                    &scene_with_alias_layers(&resolved_scene(&scene.model), &scene.alias_layers),
                    &scene.layer_tokens,
                    &scene.key_tokens,
                    dimensions.width(),
                    dimensions.height(),
                    NativeSceneGrades {
                        layers: &BTreeMap::new(),
                        scene_inputs: &BTreeMap::new(),
                    },
                )
                .ok()?;
                graph
                    .insert_with_mode(scene.output, built, native_flatten_mode(*mode))
                    .ok()?;
            }
            let limits = native_flatten_limits(self.limits);
            let mut updates = Vec::with_capacity(self.scenes.len());
            for (scene, (_, mode)) in self.scenes.iter().zip(&modes) {
                let flattened =
                    plan_flatten(&graph, scene.output, OutputTarget::Program, limits).ok()?;
                let composition = flattened.scene_plan(scene.output)?.clone();
                let hoisted = flattened
                    .hoisted()
                    .iter()
                    .filter(|hoisted| hoisted.consumer == scene.output)
                    .collect::<Vec<_>>();
                let hoisted_layers = hoisted.len();
                let hoisted_scenes = hoisted
                    .iter()
                    .filter_map(|hoisted| output_to_scene.get(&hoisted.bypassed).copied())
                    .collect::<BTreeSet<_>>();
                let (sources, dependencies) = if hoisted_layers == 0 {
                    (
                        scene.sources.clone(),
                        native_scene_dependencies(&scene.sources, scene.black_scene),
                    )
                } else {
                    let sources = native_composition_sources(&composition, &token_sources).ok()?;
                    let dependencies = native_scene_dependencies(&sources, scene.black_scene);
                    (sources, dependencies)
                };
                updates.push(FlatUpdate {
                    mode: *mode,
                    composition,
                    hoisted_layers,
                    hoisted_scenes,
                    sources,
                    dependencies,
                });
            }
            Some(updates)
        }();
        if let Some(updates) = update {
            for (scene, update) in self.scenes.iter_mut().zip(updates) {
                scene.flatten_mode = update.mode;
                scene.composition = update.composition;
                scene.hoisted_layers = update.hoisted_layers;
                scene.hoisted_scenes = update.hoisted_scenes;
                scene.flatten_sources = update.sources;
                scene.flatten_dependencies = update.dependencies;
            }
        } else {
            for (scene, (_, mode)) in self.scenes.iter_mut().zip(modes) {
                scene.flatten_mode = mode;
                scene.composition = scene.plain_composition.clone();
                scene.hoisted_layers = 0;
                scene.hoisted_scenes.clear();
                scene.flatten_sources = scene.sources.clone();
                scene.flatten_dependencies = scene.scene_dependencies().collect();
            }
        }
        true
    }

    #[must_use]
    pub fn active_layer_count(&self) -> usize {
        self.scenes
            .iter()
            .map(|scene| scene.composition.layers().len())
            .sum()
    }

    /// Maximum simultaneous scene, transition, and previous Program targets.
    #[must_use]
    pub const fn peak_rgba16f_targets(&self) -> usize {
        self.peak_rgba16f_targets
    }

    #[must_use]
    pub const fn transient_rgba16f_bytes(&self) -> u64 {
        self.transient_rgba16f_bytes
    }

    /// How many inputs (audio strips) the plan realizes.
    #[must_use]
    pub fn input_count(&self) -> usize {
        self.audio.input_count()
    }

    /// Returns every configured output in stable project order.
    #[must_use]
    pub fn output_ids(&self) -> &[OutputId] {
        &self.program_outputs
    }

    #[cfg(test)]
    pub(super) fn scene_execution(&self, inputs: &[InputId]) -> Option<NativeSceneExecution> {
        scene_execution_for_routes(
            inputs
                .iter()
                .map(|input| self.video_routes.get(input).copied()),
            &self.scenes,
        )
    }

    fn scene_recompiles(
        &self,
        scene: SceneId,
        frame: &FrameResult,
        grades: NativeSceneGrades<'_>,
    ) -> bool {
        self.scenes
            .iter()
            .find(|candidate| candidate.id == scene)
            .is_some_and(|candidate| candidate.will_recompile(frame, grades))
    }

    /// Whether any nested scene hoisted into `scene`'s static plan has to
    /// recompile this frame, so the hoisted copy is stale and the scene
    /// must draw its unflattened composition instead.
    fn flattened_child_recompiles(
        &self,
        scene: &NativeScenePlan,
        frame: &FrameResult,
        grades: NativeSceneGrades<'_>,
    ) -> bool {
        scene
            .hoisted_scenes
            .iter()
            .any(|child| self.scene_recompiles(*child, frame, grades))
    }

    /// The composition and source bindings for one scene this frame: the
    /// static flattened plan while no hoisted child recompiles, otherwise
    /// the unflattened recompilation or static fallback.
    pub(super) fn frame_scene_draw<'a>(
        &'a self,
        scene: &'a NativeScenePlan,
        frame: &FrameResult,
        width: u32,
        height: u32,
        grades: NativeSceneGrades<'_>,
    ) -> (
        std::borrow::Cow<'a, CompositionPlan>,
        &'a [(SourceId, NativeSceneSource)],
    ) {
        if !scene.will_recompile(frame, grades)
            && !self.flattened_child_recompiles(scene, frame, grades)
        {
            return (
                std::borrow::Cow::Borrowed(&scene.composition),
                &scene.flatten_sources,
            );
        }
        match scene
            .will_recompile(frame, grades)
            .then(|| scene.recompiled(frame, width, height, grades))
            .flatten()
        {
            Some(composition) => (std::borrow::Cow::Owned(composition), &scene.sources),
            None => (
                std::borrow::Cow::Borrowed(&scene.plain_composition),
                &scene.sources,
            ),
        }
    }

    /// Scene execution for one authoritative frame: a static flattened
    /// scene uses the planner's effective dependency closure (an Auto
    /// hoisted child need not render), while a posed or graded scene, or
    /// one whose hoisted child recompiles, draws unflattened and requires
    /// its planned dependencies.
    pub(super) fn scene_execution_for_frame(
        &self,
        inputs: &[InputId],
        frame: &FrameResult,
    ) -> Option<NativeSceneExecution> {
        let grades = NativeSceneGrades {
            layers: &self.grades.layers,
            scene_inputs: &self.grades.scene_inputs,
        };
        let dependencies = self
            .scenes
            .iter()
            .map(|scene| {
                let recompiles = scene.will_recompile(frame, grades)
                    || self.flattened_child_recompiles(scene, frame, grades);
                let dependencies = if recompiles {
                    scene.scene_dependencies().collect()
                } else {
                    scene.flattened_dependencies().copied().collect()
                };
                (scene.id, dependencies)
            })
            .collect();
        scene_execution_with_dependencies(
            inputs
                .iter()
                .map(|input| self.video_routes.get(input).copied()),
            &self.scenes,
            dependencies,
        )
    }

    pub(super) fn program_overlays(
        frame: &FrameResult,
        output: OutputId,
    ) -> Vec<NativeProgramOverlay> {
        frame
            .overlays
            .iter()
            .filter(|overlay| overlay.is_active() && overlay.is_included_in(output))
            .filter_map(|overlay| {
                overlay.source().map(|input| NativeProgramOverlay {
                    source: NativeOverlaySource::Input(input),
                    opacity: overlay.opacity(),
                    position: overlay.position(),
                    border: overlay.border(),
                    motion: overlay.motion(),
                })
            })
            .collect()
    }
}

fn maximum_native_execution_peak(
    routes: &BTreeMap<InputId, NativeVideoRoute>,
    stinger_routes: &[NativeVideoRoute],
    scenes: &[NativeScenePlan],
    output_count: usize,
) -> Result<usize, NativeProjectPlanError> {
    let routes = routes.values().copied().collect::<Vec<_>>();
    let mut maximum = output_count
        .checked_mul(2)
        .and_then(|targets| targets.checked_add(2))
        .ok_or(NativeProjectPlanError::TransientTargetCountOverflow)?;
    let overlay_execution = scene_execution_for_routes(routes.iter().copied().map(Some), scenes)
        .ok_or(NativeProjectPlanError::TransientTargetCountOverflow)?;
    maximum = maximum.max(native_execution_peak(&overlay_execution, output_count)?);
    for primary in &routes {
        for secondary in &routes {
            let execution = scene_execution_for_routes([Some(*primary), Some(*secondary)], scenes)
                .ok_or(NativeProjectPlanError::TransientTargetCountOverflow)?;
            maximum = maximum.max(native_execution_peak(&execution, output_count)?);
            for stinger in stinger_routes {
                let execution = scene_execution_for_routes(
                    [Some(*primary), Some(*secondary), Some(*stinger)],
                    scenes,
                )
                .ok_or(NativeProjectPlanError::TransientTargetCountOverflow)?;
                maximum = maximum.max(native_execution_peak(&execution, output_count)?);
            }
        }
    }
    Ok(maximum)
}

fn scene_execution_for_routes(
    routes: impl IntoIterator<Item = Option<NativeVideoRoute>>,
    scenes: &[NativeScenePlan],
) -> Option<NativeSceneExecution> {
    let dependencies = scenes
        .iter()
        .map(|scene| (scene.id, scene.scene_dependencies().collect()))
        .collect();
    scene_execution_with_dependencies(routes, scenes, dependencies)
}

fn scene_execution_with_dependencies(
    routes: impl IntoIterator<Item = Option<NativeVideoRoute>>,
    scenes: &[NativeScenePlan],
    mut dependencies: BTreeMap<SceneId, Vec<SceneId>>,
) -> Option<NativeSceneExecution> {
    let roots = routes
        .into_iter()
        .flatten()
        .filter_map(|route| match route {
            NativeVideoRoute::Scene(scene) => Some(scene),
            NativeVideoRoute::Leaf(_) => None,
        })
        .collect::<BTreeSet<_>>();
    let mut required = roots.clone();
    for scene in scenes.iter().rev() {
        if required.contains(&scene.id) {
            required.extend(dependencies.get(&scene.id)?.iter().copied());
        }
    }
    let mut remaining_consumers = required
        .iter()
        .map(|scene| (*scene, 0_usize))
        .collect::<BTreeMap<_, _>>();
    for scene in scenes {
        if !required.contains(&scene.id) {
            continue;
        }
        for &dependency in dependencies.get(&scene.id)? {
            let consumers = remaining_consumers.get_mut(&dependency)?;
            *consumers = consumers.checked_add(1)?;
        }
    }
    dependencies.retain(|scene, _| required.contains(scene));
    Some(NativeSceneExecution {
        roots,
        required,
        remaining_consumers,
        dependencies,
    })
}

fn native_execution_peak(
    execution: &NativeSceneExecution,
    output_count: usize,
) -> Result<usize, NativeProjectPlanError> {
    // One fenced slot retains the full scene closure and shared Program base.
    // Every configured output retains both its previous and newly rendered
    // texture while the final output also has one composition target in flight.
    execution
        .required
        .len()
        .checked_add(NATIVE_PROJECT_IN_FLIGHT_SLOTS)
        .and_then(|targets| targets.checked_add(output_count))
        .and_then(|targets| targets.checked_add(output_count))
        .and_then(|targets| targets.checked_add(1))
        .ok_or(NativeProjectPlanError::TransientTargetCountOverflow)
}

/// An alias chain's concrete source and the requested alias's own layer
/// state (IN-024).
struct ResolvedAlias<'a> {
    concrete: &'a fm_model::Input,
    crop: Option<fm_model::CropRect>,
    effects: Vec<fm_model::LayerEffect>,
    mask: Option<fm_model::RectMask>,
    opacity: u8,
}

/// Follows an alias chain to its first non-alias input (IN-024).
fn resolve_alias_target<'a>(
    input: InputId,
    inputs: &BTreeMap<InputId, &'a fm_model::Input>,
) -> Result<ResolvedAlias<'a>, NativeProjectPlanError> {
    // Only the requested alias's own crop and effects apply; those on
    // intermediate aliases are ignored, matching `fm_model::SourceResolver`.
    let requested = inputs
        .get(&input)
        .copied()
        .ok_or(NativeProjectPlanError::MissingInput(input))?;
    let (crop, effects, mask, opacity) = match &requested.kind {
        InputKind::Alias {
            crop,
            effects,
            mask,
            opacity,
            ..
        } => (*crop, effects.clone(), *mask, *opacity),
        _ => (None, Vec::new(), None, u8::MAX),
    };
    let mut current = input;
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(current) {
            return Err(NativeProjectPlanError::AliasCycle { input: current });
        }
        let model = inputs
            .get(&current)
            .copied()
            .ok_or(NativeProjectPlanError::MissingInput(current))?;
        match &model.kind {
            InputKind::Alias { target, .. } => current = *target,
            _ => {
                return Ok(ResolvedAlias {
                    concrete: model,
                    crop,
                    effects,
                    mask,
                    opacity,
                });
            }
        }
    }
}

/// A Scene id no project scene uses, for the black scene behind mix feeds.
fn synthetic_black_scene_id(
    scenes: &BTreeMap<SceneId, &fm_model::Scene>,
) -> Result<SceneId, NativeProjectPlanError> {
    let mut candidate = u128::MAX;
    for _ in 0..1024 {
        if let Some(id) = core::num::NonZeroU128::new(candidate) {
            let id = SceneId::new(id);
            if !scenes.contains_key(&id) {
                return Ok(id);
            }
        }
        candidate = candidate.saturating_sub(1);
    }
    Err(NativeProjectPlanError::SourceTokenExhausted)
}

fn resolve_scene_source(
    source: SourceRef,
    inputs: &BTreeMap<InputId, &fm_model::Input>,
    scenes: &BTreeMap<SceneId, &fm_model::Scene>,
) -> Result<NativeSceneSource, NativeProjectPlanError> {
    match source {
        SourceRef::Input(input) => {
            let resolved = resolve_alias_target(input, inputs)?;
            let model = resolved.concrete;
            let source = match &model.kind {
                InputKind::Scene { scene_id, .. } => {
                    if !scenes.contains_key(scene_id) {
                        return Err(NativeProjectPlanError::MissingScene(*scene_id));
                    }
                    NativeAliasSource::Scene(*scene_id)
                }
                InputKind::MixFeed(feed) => NativeAliasSource::Feed(*feed),
                _ => NativeAliasSource::Leaf(model.id),
            };
            Ok(match resolved.crop {
                Some(crop) => NativeSceneSource::Alias {
                    input,
                    source,
                    crop: [crop.x, crop.y, crop.width, crop.height],
                },
                None => match source {
                    NativeAliasSource::Leaf(leaf) => NativeSceneSource::Leaf(leaf),
                    NativeAliasSource::Scene(scene) => NativeSceneSource::Scene(scene),
                    NativeAliasSource::Feed(feed) => NativeSceneSource::Feed { input, feed },
                },
            })
        }
        SourceRef::Scene(scene) => {
            if !scenes.contains_key(&scene) {
                return Err(NativeProjectPlanError::MissingScene(scene));
            }
            Ok(NativeSceneSource::Scene(scene))
        }
    }
}

fn visit_native_scene(
    scene: SceneId,
    inputs: &BTreeMap<InputId, &fm_model::Input>,
    scenes: &BTreeMap<SceneId, &fm_model::Scene>,
    visiting: &mut BTreeSet<SceneId>,
    visited: &mut BTreeSet<SceneId>,
    order: &mut Vec<SceneId>,
) -> Result<(), NativeProjectPlanError> {
    if visited.contains(&scene) {
        return Ok(());
    }
    if !visiting.insert(scene) {
        return Err(NativeProjectPlanError::SceneCycle { scene });
    }
    let model = scenes
        .get(&scene)
        .ok_or(NativeProjectPlanError::MissingScene(scene))?;
    let mut dependencies = BTreeSet::new();
    for layer in model.layers.iter().filter(|layer| layer.enabled) {
        dependencies.insert(resolve_scene_source(layer.source, inputs, scenes)?);
        // A key/fill key input that draws a nested scene is a dependency
        // too (Protocol 2.194); a missing or non-scene key input draws
        // nothing and does not change the render order.
        if let Some(key_input) = layer.key.and_then(fm_model::LayerKey::key_input)
            && let Ok(source) = resolve_scene_source(SourceRef::Input(key_input), inputs, scenes)
        {
            dependencies.insert(source);
        }
    }
    for dependency in dependencies {
        match dependency {
            NativeSceneSource::Scene(dependency)
            | NativeSceneSource::Alias {
                source: NativeAliasSource::Scene(dependency),
                ..
            } => visit_native_scene(dependency, inputs, scenes, visiting, visited, order)?,
            _ => {}
        }
    }
    visiting.remove(&scene);
    visited.insert(scene);
    order.push(scene);
    Ok(())
}
