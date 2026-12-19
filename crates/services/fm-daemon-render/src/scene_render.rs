//! CPU-reference composition of Scene inputs for the monitor tap and exact
//! scene previews.
//!
//! Adapted from the CLI's scene renderer. Layer geometry, crops, and masks are
//! authored in project pixels, but a monitor picture is at most 640x360, so
//! the scene is composed directly at the monitor size: sources are rendered at
//! the monitor size and every project-pixel coordinate is mapped onto the
//! monitor grid first. Composing at the project size and downscaling cost
//! roughly the project/monitor area ratio more (9x at 1080p, seconds per
//! picture in a debug build) for a picture that nearest-neighbor downscaling
//! then mostly threw away.
//!
//! Leaf pictures come from a [`SceneSources`]: the simulated pipeline draws
//! enabled simulated inputs (the monitor tap and a simulated daemon's
//! previews), and a native daemon's exact previews draw the latest frames
//! its media pipeline holds ([`crate::scene_preview`]). A layer naming a
//! nested scene (directly or through a Scene input) draws that scene
//! composed on its own canvas at the same grid in its Hold pose, as the
//! compositor's reference meaning of a nested scene defines it
//! (`fm_compositor::flatten`): background, layers, clipped to the canvas,
//! and the premultiplied picture then used as the layer's source. The
//! daemon's CPU scene path maps the reachable project scenes into the
//! compositor's flatten planner ([`plan_flatten`]) with each scene's authored
//! [`SceneFlattenMode`]: `auto` may hoist an exact single-layer full-frame
//! nested scene into its consumer, while `precompose` keeps a deliberate
//! shared intermediate. The planner bounds nesting
//! ([`MAX_NESTED_SCENE_DEPTH`] levels, [`MAX_NESTED_SCENES`] distinct scenes
//! per composition), live intermediates, and peak intermediate bytes; every
//! nested scene is still composed once. A source the [`SceneSources`] cannot
//! draw, effects the CPU reference rejects, crops and masks outside the
//! project-size source, or composition past those bounds yield `None` rather
//! than an invented picture, exactly as at the project size.
//!
//! A composition grades like the native path (SW-019) when given the
//! project's compiled grades: each leaf layer's source carries its input
//! grade and then the layer's own scene layer grade, both applied by the
//! compositor after the layer's effects and before its transform. A Scene
//! input's own input grade colours the composed scene picture it shows: a
//! layer drawing a nested scene through a Scene input carries that input's
//! grade and then its own layer grade over the nested scene's graded
//! layers (a layer naming the scene directly carries only its layer
//! grade), and a scene composed for a Scene input ([`render_scene`],
//! [`render_scene_model`] with `shown_by`) is graded with that input's
//! grade after its layers are composed.

use std::collections::{BTreeMap, BTreeSet};

use fm_compositor::{
    AlphaMode, CompositionPlan, CpuSourceFrame, CropRect, Effect, FlattenLimits, FlattenMode,
    FlattenPlan, ImageFrame, OutputTarget, RectMask, Rgba8, Rotation, Scene, SceneGraph, SourceId,
    SourceLayer, Transform, execute_flatten_cpu, plan_flatten,
};
use fm_engine::CompiledProjectGrades;
use fm_model::fm_animation::ClipState;
use fm_model::{
    Input, InputKind, Project, SceneFlattenMode, SceneLayerRef, SimulatedVideo, SourceRef,
};
use fm_sim::SimulatedPipeline;
use fm_types::{InputId, SceneId};

/// Deepest chain of nested scenes below the composed scene (the composed
/// scene alone is depth 0), as the compositor's flatten planner bounds it.
pub const MAX_NESTED_SCENE_DEPTH: usize = FlattenLimits::DEFAULT_MAX_DEPTH;

/// Most distinct nested scenes one composition draws, each composed once.
/// The planner counts the root among its bounded scene total, so the daemon
/// passes one more than this constant as its scene bound.
pub const MAX_NESTED_SCENES: usize = FlattenLimits::DEFAULT_MAX_SCENES;

/// Where a composed scene's leaf (non-scene) pictures come from.
pub trait SceneSources {
    /// Whether leaf input `input` can be drawn at all. Decided per input,
    /// independent of the grid, so a layer too thin to cover a pixel still
    /// refuses a scene whose source cannot be drawn.
    fn draws(&self, input: &Input) -> bool;

    /// The picture of leaf input `input` at `frame_number`, `width`x`height`
    /// (the composition grid, the whole project canvas mapped onto it), in
    /// the straight-alpha RGBA8 a scene layer reads, or `None` when it
    /// cannot be drawn honestly.
    fn leaf(&self, input: &Input, frame_number: u64, width: u32, height: u32)
    -> Option<ImageFrame>;
}

/// The simulated pipeline draws enabled simulated inputs at its own size.
impl SceneSources for SimulatedPipeline {
    fn draws(&self, input: &Input) -> bool {
        is_simulated(input)
    }

    fn leaf(
        &self,
        input: &Input,
        frame_number: u64,
        width: u32,
        height: u32,
    ) -> Option<ImageFrame> {
        if !is_simulated(input) || (self.width(), self.height()) != (width, height) {
            return None;
        }
        self.render_source(input.id, frame_number).ok()
    }
}

/// Returns the scene a Scene input depicts, or `None` for any other input.
pub fn scene_of_input(project: &Project, input: InputId) -> Option<SceneId> {
    project
        .inputs()
        .iter()
        .find(|candidate| candidate.id == input)
        .and_then(|input| match input.kind {
            InputKind::Scene { scene_id, .. } => Some(scene_id),
            _ => None,
        })
}

/// Composes the scene Scene input `input` shows at the `pipeline`
/// dimensions (the fitted monitor size), mapping the scene's project-pixel
/// geometry onto that grid, with every layer in the animation `pose` (see
/// [`fm_model::Scene::posed`]) and graded with `grades` (each leaf layer's
/// input grade, then its own layer grade, then `input`'s grade over the
/// composed picture). Returns `None` when the scene cannot be rendered
/// honestly.
///
/// Edges map with the same rule nearest-neighbor downscaling samples by
/// (output pixel `x` shows project pixel `floor(x * project / output)`), so a
/// layer covers the same monitor pixels it would after composing at the
/// project size and downscaling; a layer too thin to cover any monitor pixel
/// is skipped, as downscaling would have dropped it.
pub fn render_scene(
    project: &Project,
    input: InputId,
    pipeline: &SimulatedPipeline,
    frame_number: u64,
    pose: ClipState,
    grades: &CompiledProjectGrades,
) -> Option<ImageFrame> {
    render_scene_with_sources(
        project,
        input,
        pipeline,
        (pipeline.width(), pipeline.height()),
        frame_number,
        pose,
        grades,
    )
}

/// [`render_scene`] with `sources` drawing its leaves at `(width, height)`
/// (the composition grid): the monitor tap's own adapter also draws
/// document inputs, which the simulated pipeline cannot.
pub fn render_scene_with_sources(
    project: &Project,
    input: InputId,
    sources: &dyn SceneSources,
    (width, height): (u32, u32),
    frame_number: u64,
    pose: ClipState,
    grades: &CompiledProjectGrades,
) -> Option<ImageFrame> {
    let scene = scene_of_input(project, input)?;
    let model = project
        .scenes()
        .iter()
        .find(|candidate| candidate.id == scene)?;
    render_scene_model(
        project,
        model,
        sources,
        (width, height),
        frame_number,
        pose,
        Some(grades),
        Some(input),
    )
}

/// [`render_scene`] of a scene model rather than one of `project`'s (an
/// exact scene preview renders the engine's scene, possibly with a draft
/// animation) at the `size` grid, its leaves drawn by `sources`; its
/// layers' inputs and nested scenes still come from `project`. `grades`,
/// when given, grades the layers as [`render_scene`] describes and, with
/// `shown_by`, the composed picture with that Scene input's grade.
#[allow(clippy::too_many_arguments)] // one composition: scene, grid, time, grades
pub fn render_scene_model(
    project: &Project,
    scene: &fm_model::Scene,
    sources: &dyn SceneSources,
    (width, height): (u32, u32),
    frame_number: u64,
    pose: ClipState,
    grades: Option<&CompiledProjectGrades>,
    shown_by: Option<InputId>,
) -> Option<ImageFrame> {
    let dimensions = project.settings().video.dimensions;
    let grid = MonitorGrid {
        project_width: dimensions.width(),
        project_height: dimensions.height(),
        width,
        height,
    };
    let place = |layer: &fm_model::Layer| grid.layer(layer);
    let composed = Composer::new(project, sources, (width, height), frame_number, &place)
        .with_grades(grades)
        .compose(scene, pose)?;
    match grades
        .zip(shown_by)
        .and_then(|(grades, input)| grades.input(input))
    {
        Some(grade) => grade_premultiplied(&composed, grade),
        None => Some(composed),
    }
}

/// Grades a composed (premultiplied RGBA8) picture on its straight colour,
/// as the compositor grades a premultiplied layer: straightened (rounded),
/// graded, and premultiplied again, alpha unchanged. Opaque pixels are
/// graded exactly as they are.
pub fn grade_premultiplied(
    image: &ImageFrame,
    grade: &fm_compositor::CompiledGrade,
) -> Option<ImageFrame> {
    let width = usize::try_from(image.width()).ok()?;
    let row_bytes = width.checked_mul(4)?;
    let height = usize::try_from(image.height()).ok()?;
    let mut straight = Vec::with_capacity(row_bytes.checked_mul(height)?);
    for row in image.pixels().chunks(image.stride()).take(height) {
        for pixel in row.get(..row_bytes)?.as_chunks::<4>().0 {
            let alpha = pixel[3];
            let unpremultiply = |channel: u8| match alpha {
                0 => 0,
                u8::MAX => channel,
                _ => u8::try_from(
                    (u16::from(channel) * 255 + u16::from(alpha) / 2) / u16::from(alpha),
                )
                .unwrap_or(u8::MAX),
            };
            straight.extend_from_slice(&[
                unpremultiply(pixel[0]),
                unpremultiply(pixel[1]),
                unpremultiply(pixel[2]),
                alpha,
            ]);
        }
    }
    let straight = ImageFrame::new(image.width(), image.height(), row_bytes, straight).ok()?;
    let graded = fm_compositor::apply_grade(&straight, grade).ok()?;
    fm_video::premultiply_alpha(&graded).ok()
}

/// Composes at the project size and downscales: the reference the monitor
/// path is compared against, and what it replaced.
#[cfg(test)]
pub fn render_scene_at_project_size(
    project: &Project,
    scene: SceneId,
    project_pipeline: &SimulatedPipeline,
    frame_number: u64,
    width: u32,
    height: u32,
    pose: ClipState,
) -> Option<ImageFrame> {
    let scene = project
        .scenes()
        .iter()
        .find(|candidate| candidate.id == scene)?;
    let place = |layer: &fm_model::Layer| Some(Placement::Draw(Box::new(layer.clone())));
    let composed = Composer::new(
        project,
        project_pipeline,
        (project_pipeline.width(), project_pipeline.height()),
        frame_number,
        &place,
    )
    .compose(scene, pose)?;
    if composed.width() == width && composed.height() == height {
        return Some(composed);
    }
    fm_video::scale_nearest(&composed, width, height).ok()
}

/// A pipeline at exactly `width`x`height` holding every simulated input of
/// `project` (as the monitor tap builds its own), or `None` when the size
/// cannot form a picture.
pub fn simulated_pipeline(project: &Project, width: u32, height: u32) -> Option<SimulatedPipeline> {
    let mut pipeline = SimulatedPipeline::new(width, height).ok()?;
    for input in project.inputs() {
        let InputKind::Simulated(simulated) = &input.kind else {
            continue;
        };
        let pattern = match simulated.video {
            SimulatedVideo::Bars => fm_sim::SourcePattern::Bars,
            SimulatedVideo::Solid(color) => fm_sim::SourcePattern::Solid(Rgba8::new(
                color.red,
                color.green,
                color.blue,
                color.alpha,
            )),
        };
        pipeline
            .register(fm_sim::SimulatedSource::new(input.id, pattern))
            .ok()?;
    }
    Some(pipeline)
}

/// Where one project-pixel layer lands on the composition grid.
enum Placement {
    Draw(Box<fm_model::Layer>),
    /// The layer covers no output pixel.
    Skip,
}

/// What one layer draws: a leaf input's picture or a nested scene's.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Feed {
    Leaf(InputId),
    Scene(SceneId),
}

/// Maps one project-pixel layer onto the grid; `None` refuses the scene.
type Place<'a> = &'a dyn Fn(&fm_model::Layer) -> Option<Placement>;

const LEAF_SOURCE_BASE: u64 = 1 << 63;

const SCENE_FLATTEN_LIMITS: FlattenLimits = FlattenLimits {
    max_depth: MAX_NESTED_SCENE_DEPTH,
    max_scenes: MAX_NESTED_SCENES + 1,
    max_live_intermediates: MAX_NESTED_SCENES,
    max_intermediate_bytes: FlattenLimits::DEFAULT_MAX_INTERMEDIATE_BYTES,
};

#[derive(Default)]
struct GraphIds {
    scenes: BTreeMap<SceneId, SourceId>,
    leaves: BTreeMap<InputId, SourceId>,
    next_scene: u64,
    next_leaf: u64,
}

impl GraphIds {
    fn scene(&mut self, scene: SceneId) -> Option<SourceId> {
        if let Some(&source) = self.scenes.get(&scene) {
            return Some(source);
        }
        let source = SourceId::new(self.next_scene);
        self.next_scene = self.next_scene.checked_add(1)?;
        self.scenes.insert(scene, source);
        Some(source)
    }

    fn leaf(&mut self, input: InputId) -> Option<SourceId> {
        if let Some(&source) = self.leaves.get(&input) {
            return Some(source);
        }
        let offset = self.next_leaf;
        self.next_leaf = self.next_leaf.checked_add(1)?;
        let source = SourceId::new(LEAF_SOURCE_BASE.checked_add(offset)?);
        self.leaves.insert(input, source);
        Some(source)
    }
}

struct GraphBuilder<'b, 'a> {
    composer: &'b Composer<'a>,
    graph: SceneGraph,
    ids: GraphIds,
    mapped: BTreeSet<SceneId>,
    leaves: BTreeMap<SourceId, InputId>,
}

struct PreparedComposition {
    plan: FlattenPlan,
    leaves: BTreeMap<SourceId, InputId>,
}

impl GraphBuilder<'_, '_> {
    fn map_scene(&mut self, scene: &fm_model::Scene, pose: ClipState) -> Option<SourceId> {
        let source = self.ids.scene(scene.id)?;
        if !self.mapped.insert(scene.id) {
            return Some(source);
        }
        let mode = match self.composer.project.scene_flatten_mode(scene.id) {
            SceneFlattenMode::Auto => FlattenMode::Auto,
            SceneFlattenMode::Precompose => FlattenMode::Precompose,
        };
        let composed = self.build_scene(scene, pose)?;
        self.graph.insert_with_mode(source, composed, mode).ok()?;
        Some(source)
    }

    fn feed_source(&mut self, feed: Feed) -> Option<SourceId> {
        match feed {
            Feed::Leaf(input) => {
                let source = self.ids.leaf(input)?;
                self.leaves.insert(source, input);
                Some(source)
            }
            Feed::Scene(scene) => {
                if let Some(&source) = self.ids.scenes.get(&scene) {
                    return Some(source);
                }
                let project = self.composer.project;
                let model = project
                    .scenes()
                    .iter()
                    .find(|candidate| candidate.id == scene)?;
                self.map_scene(model, ClipState::Hold)
            }
        }
    }

    #[allow(clippy::too_many_lines)] // one pass over layers, sources, and alias state
    fn build_scene(&mut self, scene: &fm_model::Scene, pose: ClipState) -> Option<Scene> {
        let composer = self.composer;
        let dimensions = composer.project.settings().video.dimensions;
        let model = scene.posed(pose, dimensions.width(), dimensions.height());
        let model = &model;
        let background = model.background;
        let mut composition = Scene::new(
            composer.width,
            composer.height,
            Rgba8::new(
                background.red,
                background.green,
                background.blue,
                background.alpha,
            ),
        )
        .ok()?;
        let mut enabled = 0_usize;
        for layer in &model.layers {
            if !layer.enabled {
                continue;
            }
            if enabled == CompositionPlan::MAX_LAYERS {
                return None;
            }
            enabled += 1;
            let feed = composer.feed(layer.source)?;
            // Acceptance is decided in project pixels, independent of the grid.
            if let Feed::Leaf(input) = feed
                && !composer.sources.draws(composer.input(input)?)
            {
                return None;
            }
            if !bounds_fit(
                layer.crop,
                layer.mask,
                dimensions.width(),
                dimensions.height(),
            ) {
                return None;
            }
            let Placement::Draw(mut placed) = (composer.place)(layer)? else {
                continue;
            };
            // An alias's own effects apply after its crop and before the
            // effects of a layer that draws it (IN-024).
            if let SourceRef::Input(input) = layer.source
                && let Some(Input {
                    kind:
                        InputKind::Alias {
                            effects,
                            opacity,
                            mask,
                            ..
                        },
                    ..
                }) = composer.input(input)
            {
                let mut merged = effects.clone();
                merged.append(&mut placed.effects);
                placed.effects = merged;
                if let Some(mask) = mask {
                    if placed.mask.is_some() {
                        return None;
                    }
                    placed.mask = Some(*mask);
                }
                placed.opacity =
                    u8::try_from((u16::from(placed.opacity) * u16::from(*opacity)) / 255)
                        .unwrap_or(0);
            }
            // A key/fill layer (SW-008) also binds its key input's picture
            // (a leaf or a nested Scene input, Protocol 2.194); without a
            // drawable picture input the layer is not drawn.
            let key_feed = match layer.key.and_then(fm_model::LayerKey::key_input) {
                None => None,
                Some(input) => match composer.feed(SourceRef::Input(input)) {
                    Some(feed @ Feed::Leaf(leaf))
                        if composer
                            .input(leaf)
                            .is_some_and(|input| composer.sources.draws(input)) =>
                    {
                        Some(feed)
                    }
                    Some(feed @ Feed::Scene(_)) => Some(feed),
                    _ => continue,
                },
            };
            let token = self.feed_source(feed)?;
            let key_token = match key_feed {
                Some(key_feed) => Some(self.feed_source(key_feed)?),
                None => None,
            };
            let mut built = compositor_layer(token, &placed, key_token);
            // A nested scene is composed by the planner into a premultiplied
            // RGBA8 intermediate; leaf sources are straight RGBA8.
            if matches!(feed, Feed::Scene(_)) {
                built = built.with_alpha_mode(AlphaMode::Premultiplied);
            }
            composition.push_layer(composer.graded(built, model.id, layer));
        }
        Some(composition)
    }
}

/// One composition: its grid, its leaf sources, the grades it applies, and
/// the authored flatten mode mapped into the compositor planner.
struct Composer<'a> {
    project: &'a Project,
    sources: &'a dyn SceneSources,
    grades: Option<&'a CompiledProjectGrades>,
    width: u32,
    height: u32,
    frame_number: u64,
    place: Place<'a>,
}

impl<'a> Composer<'a> {
    fn new(
        project: &'a Project,
        sources: &'a dyn SceneSources,
        (width, height): (u32, u32),
        frame_number: u64,
        place: Place<'a>,
    ) -> Self {
        Self {
            project,
            sources,
            grades: None,
            width,
            height,
            frame_number,
            place,
        }
    }

    /// Grades every layer with `grades` (SW-019); `None` composes ungraded.
    fn with_grades(mut self, grades: Option<&'a CompiledProjectGrades>) -> Self {
        self.grades = grades;
        self
    }

    /// `layer` of `scene` graded: the input grade of the input it names (a
    /// leaf's, or a Scene input's over the nested scene's picture, whose
    /// layers were graded when it was composed), then the layer's own
    /// grade. A layer naming a scene directly carries only its layer grade.
    fn graded(
        &self,
        mut layer: SourceLayer,
        scene: SceneId,
        source: &fm_model::Layer,
    ) -> SourceLayer {
        let Some(grades) = self.grades else {
            return layer;
        };
        if let SourceRef::Input(input) = source.source
            && let Some(grade) = grades.input(input)
        {
            layer = layer.with_grade(grade.clone());
        }
        if let Some(grade) = grades.layer(SceneLayerRef::new(scene, source.id)) {
            layer = layer.with_layer_grade(grade.clone());
        }
        layer
    }

    fn input(&self, input: InputId) -> Option<&'a Input> {
        self.project
            .inputs()
            .iter()
            .find(|candidate| candidate.id == input)
    }

    /// What `source` draws: a nested scene for a scene reference or an
    /// input (directly or through an alias chain) ending at a Scene input,
    /// a concrete leaf otherwise; `None` for a missing or cyclic input.
    fn feed(&self, source: SourceRef) -> Option<Feed> {
        match source {
            SourceRef::Scene(scene) => Some(Feed::Scene(scene)),
            SourceRef::Input(input) => {
                let mut current = input;
                for _ in 0..=self.project.inputs().len() {
                    match self.input(current)?.kind {
                        InputKind::Scene { scene_id, .. } => return Some(Feed::Scene(scene_id)),
                        InputKind::Alias { target, .. } => current = target,
                        _ => return Some(Feed::Leaf(current)),
                    }
                }
                None
            }
        }
    }

    /// Maps the reachable project scenes and grades into the compositor's
    /// graph and plans the root with the authored flatten modes.
    fn prepare(&self, scene: &fm_model::Scene, pose: ClipState) -> Option<PreparedComposition> {
        let mut builder = GraphBuilder {
            composer: self,
            graph: SceneGraph::new(),
            ids: GraphIds::default(),
            mapped: BTreeSet::new(),
            leaves: BTreeMap::new(),
        };
        let root = builder.map_scene(scene, pose)?;
        let plan = plan_flatten(
            &builder.graph,
            root,
            OutputTarget::Program,
            SCENE_FLATTEN_LIMITS,
        )
        .ok()?;
        Some(PreparedComposition {
            plan,
            leaves: builder.leaves,
        })
    }

    /// Composes `scene` posed at `pose` on the grid.
    fn compose(&self, scene: &fm_model::Scene, pose: ClipState) -> Option<ImageFrame> {
        let prepared = self.prepare(scene, pose)?;
        let mut frames = Vec::with_capacity(prepared.leaves.len());
        for (&source, &input) in &prepared.leaves {
            let input = self.input(input)?;
            let frame = self
                .sources
                .leaf(input, self.frame_number, self.width, self.height)?;
            frames.push((source, frame));
        }
        let bindings = frames
            .iter()
            .map(|(source, frame)| CpuSourceFrame::new(*source, frame))
            .collect::<Vec<_>>();
        let output = execute_flatten_cpu(&prepared.plan, &bindings).ok()?;
        Some(output.frame)
    }
}

/// Maps project-pixel coordinates onto a smaller monitor grid of the same
/// picture.
#[derive(Clone, Copy)]
struct MonitorGrid {
    project_width: u32,
    project_height: u32,
    width: u32,
    height: u32,
}

impl MonitorGrid {
    /// The first monitor column whose downscaled sample lies at or after
    /// project column `x`: `ceil(x * width / project_width)`.
    fn column(self, x: i64) -> Option<i64> {
        map_edge(x, self.width, self.project_width)
    }

    fn row(self, y: i64) -> Option<i64> {
        map_edge(y, self.height, self.project_height)
    }

    /// Maps one layer onto the monitor grid.
    fn layer(self, layer: &fm_model::Layer) -> Option<Placement> {
        let geometry = layer.geometry;
        if geometry.width == 0 || geometry.height == 0 {
            // Unmapped, so the compositor refuses it exactly as before.
            return Some(Placement::Draw(Box::new(layer.clone())));
        }
        // The transform's footprint on the output: a quarter turn swaps it.
        let quarter_turn = matches!(
            geometry.rotation,
            fm_model::Rotation::Deg90 | fm_model::Rotation::Deg270
        );
        let (footprint_width, footprint_height) = if quarter_turn {
            (geometry.height, geometry.width)
        } else {
            (geometry.width, geometry.height)
        };
        let left = i64::from(geometry.translation_x);
        let top = i64::from(geometry.translation_y);
        let x0 = self.column(left)?;
        let x1 = self.column(left + i64::from(footprint_width))?;
        let y0 = self.row(top)?;
        let y1 = self.row(top + i64::from(footprint_height))?;
        if x1 <= x0 || y1 <= y0 {
            return Some(Placement::Skip);
        }
        let mapped_width = u32::try_from(x1 - x0).ok()?;
        let mapped_height = u32::try_from(y1 - y0).ok()?;
        let (width, height) = if quarter_turn {
            (mapped_height, mapped_width)
        } else {
            (mapped_width, mapped_height)
        };
        let mut placed = layer.clone();
        placed.geometry = fm_model::LayerGeometry::new(
            i32::try_from(x0).ok()?,
            i32::try_from(y0).ok()?,
            width,
            height,
            geometry.rotation,
        )
        .with_tilt(geometry.tilt_millidegrees);
        // Sources render at the monitor size, so crops and masks (authored
        // against the project-size source) map onto the same grid. Each
        // keeps at least one pixel so a thin crop or mask stays a crop or
        // mask instead of becoming invalid. `crop` is the project-size source
        // region and `mapped` its monitor counterpart.
        let (crop, mapped) = match layer.crop {
            Some(crop) => {
                let (x, width) = self.columns(crop.x, crop.width)?;
                let (y, height) = self.rows(crop.y, crop.height)?;
                let mapped = fm_model::CropRect::new(x, y, width, height);
                placed.crop = Some(mapped);
                (crop, mapped)
            }
            None => (
                fm_model::CropRect::new(0, 0, self.project_width, self.project_height),
                fm_model::CropRect::new(0, 0, self.width, self.height),
            ),
        };
        if let Some(mask) = layer.mask {
            // Mask coordinates are relative to the cropped source.
            let (x, width) = self.columns(crop.x.checked_add(mask.x)?, mask.width)?;
            let (y, height) = self.rows(crop.y.checked_add(mask.y)?, mask.height)?;
            // Clamp into the mapped crop, still keeping one pixel.
            let x = x
                .saturating_sub(mapped.x)
                .min(mapped.width.saturating_sub(1));
            let y = y
                .saturating_sub(mapped.y)
                .min(mapped.height.saturating_sub(1));
            let width = width.min(mapped.width.saturating_sub(x));
            let height = height.min(mapped.height.saturating_sub(y));
            placed.mask = Some(fm_model::RectMask {
                x,
                y,
                width,
                height,
                ..mask
            });
        }
        placed.key = layer
            .key
            .map(|key| key.with_refinement(self.refinement(key.refinement())));
        Some(Placement::Draw(Box::new(placed)))
    }

    /// A key refinement's pixel-sized reaches (choke, edge softness, light
    /// wrap width), authored in project pixels, scaled onto the grid so a
    /// downscaled preview reaches as far into the picture as Program does.
    /// Each rounds to the nearest pixel (half away from zero); a light wrap
    /// keeps at least one pixel so it stays on.
    fn refinement(self, refinement: fm_model::KeyRefinement) -> fm_model::KeyRefinement {
        if (self.width, self.height) == (self.project_width, self.project_height) {
            return refinement;
        }
        // Monitor grids keep the project's aspect, so one ratio (the mean
        // of both axes, in case rounding moved one) scales every reach.
        let ratio = f64::midpoint(
            f64::from(self.width) / f64::from(self.project_width.max(1)),
            f64::from(self.height) / f64::from(self.project_height.max(1)),
        );
        // Clamped to the model's bounds (a grid larger than the project
        // cannot reach further than they allow).
        let scale = |value: i8, low: f64, high: u8| {
            (f64::from(value) * ratio)
                .round()
                .clamp(low, f64::from(high))
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to i8/u8
        let mut scaled = fm_model::KeyRefinement {
            choke: scale(
                refinement.choke,
                -f64::from(fm_model::MAX_KEY_CHOKE),
                fm_model::MAX_KEY_CHOKE,
            ) as i8,
            edge_softness: scale(
                i8::try_from(refinement.edge_softness).unwrap_or(i8::MAX),
                0.0,
                fm_model::MAX_KEY_EDGE_SOFTNESS,
            ) as u8,
            ..refinement
        };
        if refinement.light_wrap != 0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 1..=8
            let width = scale(
                i8::try_from(refinement.light_wrap_width).unwrap_or(i8::MAX),
                1.0,
                fm_model::MAX_KEY_LIGHT_WRAP_WIDTH,
            ) as u8;
            scaled.light_wrap_width = width;
        }
        scaled
    }

    /// Maps the in-bounds project column span `start..start + length` onto
    /// the monitor grid as `(start, length)`, keeping at least one pixel. An
    /// empty span stays empty so the compositor refuses it as before.
    fn columns(self, start: u32, length: u32) -> Option<(u32, u32)> {
        span(start, length, self.width, |value| self.column(value))
    }

    fn rows(self, start: u32, length: u32) -> Option<(u32, u32)> {
        span(start, length, self.height, |value| self.row(value))
    }
}

fn span(
    start: u32,
    length: u32,
    limit: u32,
    map: impl Fn(i64) -> Option<i64>,
) -> Option<(u32, u32)> {
    let limit = i64::from(limit);
    let first = map(i64::from(start))?.clamp(0, limit - 1);
    if length == 0 {
        return Some((u32::try_from(first).ok()?, 0));
    }
    let end = map(i64::from(start) + i64::from(length))?.clamp(first + 1, limit);
    Some((u32::try_from(first).ok()?, u32::try_from(end - first).ok()?))
}

/// `ceil(value * to / from)` for a signed coordinate.
fn map_edge(value: i64, to: u32, from: u32) -> Option<i64> {
    let scaled = value.checked_mul(i64::from(to))?;
    let from = i64::from(from);
    if from == 0 {
        return None;
    }
    Some(scaled.div_euclid(from) + i64::from(scaled.rem_euclid(from) != 0))
}

fn is_simulated(input: &Input) -> bool {
    matches!(
        &input.kind,
        InputKind::Simulated(simulated)
            if matches!(simulated.video, SimulatedVideo::Bars | SimulatedVideo::Solid(_))
    )
}

/// Crops must lie inside the source and masks inside the cropped source.
fn bounds_fit(
    crop: Option<fm_model::CropRect>,
    mask: Option<fm_model::RectMask>,
    source_width: u32,
    source_height: u32,
) -> bool {
    let inside = |x: u32, y: u32, width: u32, height: u32, limit_width: u32, limit_height: u32| {
        x.checked_add(width)
            .is_some_and(|right| right <= limit_width)
            && y.checked_add(height)
                .is_some_and(|bottom| bottom <= limit_height)
    };
    let (width, height) = match crop {
        Some(crop) => {
            if !inside(
                crop.x,
                crop.y,
                crop.width,
                crop.height,
                source_width,
                source_height,
            ) {
                return false;
            }
            (crop.width, crop.height)
        }
        None => (source_width, source_height),
    };
    mask.is_none_or(|mask| inside(mask.x, mask.y, mask.width, mask.height, width, height))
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

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_engine::CompiledProjectGrades;
    use fm_model::{
        FillLayerKey, Input, InputKind, Layer, LayerGeometry, LayerKey, Project, ProjectSettings,
        Rgba8, Rotation, Scene, SceneAnimation, SimulatedAudio, SimulatedInput, SimulatedVideo,
        SolidColor, SourceRef,
    };
    use fm_types::{
        AudioFormat, ChannelLayout, ColorMetadata, FrameRate, InputId, PixelFormat, ProjectId,
        SampleFormat, SampleRate, ScanMode, SceneId, VideoDimensions, VideoFormat,
    };

    use super::*;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn scene(value: u128) -> SceneId {
        SceneId::new(NonZeroU128::new(value).unwrap())
    }

    fn nested_key_project(key_background: Rgba8, key_input: InputId) -> Project {
        let frame_rate = FrameRate::new(25, 1).unwrap();
        let mut project = Project::new(
            ProjectId::new(NonZeroU128::new(7).unwrap()),
            "Nested key",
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
        project.add_input(Input {
            id: input(3),
            name: "Key scene input".into(),
            kind: InputKind::Scene {
                scene_id: scene(20),
                audio_source: None,
            },
            required_capabilities: Vec::new(),
        });
        project.add_input(Input {
            id: input(4),
            name: "Fill scene input".into(),
            kind: InputKind::Scene {
                scene_id: scene(10),
                audio_source: None,
            },
            required_capabilities: Vec::new(),
        });
        project.add_input(Input {
            id: input(5),
            name: "Key alias".into(),
            kind: InputKind::Alias {
                target: input(3),
                crop: None,
                effects: Vec::new(),
                opacity: u8::MAX,
                mask: None,
            },
            required_capabilities: Vec::new(),
        });
        project.add_scene(Scene {
            id: scene(20),
            name: "Key scene".into(),
            background: key_background,
            layers: Vec::new(),
            animation: SceneAnimation::default(),
        });
        project.add_scene(Scene {
            id: scene(10),
            name: "Keyed scene".into(),
            background: Rgba8::new(0, 0, 255, 255),
            layers: vec![Layer {
                id: fm_model::LayerId::new(1).unwrap(),
                name: "Fill".into(),
                source: SourceRef::Input(input(1)),
                enabled: true,
                geometry: LayerGeometry::new(0, 0, 4, 4, Rotation::Deg0),
                crop: None,
                mask: None,
                key: Some(LayerKey::Fill(FillLayerKey::linear(key_input))),
                effects: Vec::new(),
                opacity: u8::MAX,
                z_order: 0,
            }],
            animation: SceneAnimation::default(),
        });
        project
    }

    fn render(input: InputId, key_background: Rgba8, key_input: InputId) -> ImageFrame {
        let project = nested_key_project(key_background, key_input);
        let pipeline = simulated_pipeline(&project, 4, 4).unwrap();
        render_scene(
            &project,
            input,
            &pipeline,
            0,
            ClipState::Hold,
            &CompiledProjectGrades::default(),
        )
        .unwrap()
    }

    fn pixel(image: &ImageFrame, x: u32, y: u32) -> [u8; 4] {
        let pixel = image.pixel(x, y).unwrap();
        [pixel.r, pixel.g, pixel.b, pixel.a]
    }

    /// Protocol 2.194: a key/fill layer takes its matte from a Scene
    /// input's composed picture (or an alias of one), in the CPU reference
    /// the monitor tap and scene preview share.
    #[test]
    fn key_fill_layers_take_their_matte_from_a_scene_input_or_alias() {
        let white = Rgba8::new(255, 255, 255, 255);
        let black = Rgba8::OPAQUE_BLACK;
        for key_input in [input(3), input(5)] {
            let shown = render(input(4), white, key_input);
            for y in 0..4 {
                for x in 0..4 {
                    assert_eq!(pixel(&shown, x, y), [255, 255, 255, 255]);
                }
            }
            let keyed = render(input(4), black, key_input);
            for y in 0..4 {
                for x in 0..4 {
                    assert_eq!(pixel(&keyed, x, y), [0, 0, 255, 255]);
                }
            }
        }
    }

    /// SW-018: the project's authored flatten mode reaches the compositor
    /// planner in the daemon CPU scene path. An exact full-frame nested
    /// scene is hoisted under Auto and precomposed under Precompose; both
    /// render identically.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn authored_flatten_mode_reaches_the_plan_and_both_modes_render_identically() {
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
        project.add_scene(Scene {
            id: scene(20),
            name: "Nested".into(),
            background: Rgba8::new(0, 0, 0, 0),
            layers: vec![layer(1, SourceRef::Input(input(1)))],
            animation: SceneAnimation::default(),
        });
        project.add_scene(Scene {
            id: scene(10),
            name: "Parent".into(),
            background: Rgba8::new(0, 0, 255, 255),
            layers: vec![layer(2, SourceRef::Scene(scene(20)))],
            animation: SceneAnimation::default(),
        });
        let pipeline = simulated_pipeline(&project, 4, 4).unwrap();
        let model = project.scene(scene(10)).unwrap().clone();
        let render = |project: &Project| {
            render_scene_model(
                project,
                &model,
                &pipeline,
                (4, 4),
                0,
                ClipState::Hold,
                None,
                None,
            )
            .unwrap()
        };
        let plan = |project: &Project| {
            let grid = MonitorGrid {
                project_width: 4,
                project_height: 4,
                width: 4,
                height: 4,
            };
            let place = |layer: &fm_model::Layer| grid.layer(layer);
            Composer::new(project, &pipeline, (4, 4), 0, &place)
                .prepare(&model, ClipState::Hold)
                .unwrap()
                .plan
        };

        let auto = plan(&project);
        assert_eq!(auto.hoisted().len(), 1);
        assert!(auto.intermediates().is_empty());
        project
            .set_scene_flatten_mode(scene(20), SceneFlattenMode::Precompose)
            .unwrap();
        let precompose = plan(&project);
        assert!(precompose.hoisted().is_empty());
        assert_eq!(precompose.intermediates().len(), 1);
        let auto_image = render(&project);
        project
            .set_scene_flatten_mode(scene(20), SceneFlattenMode::Auto)
            .unwrap();
        let precompose_image = render(&project);
        assert_eq!(auto_image.pixels(), precompose_image.pixels());
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(pixel(&auto_image, x, y), [255, 255, 255, 255]);
                assert_eq!(pixel(&precompose_image, x, y), [255, 255, 255, 255]);
            }
        }
    }
}
