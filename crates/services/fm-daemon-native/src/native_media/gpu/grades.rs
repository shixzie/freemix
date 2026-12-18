//! GPU colour-grade preparation and uploads for [`super::NativeMediaRuntime`].

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use fm_clock::ClockTime;
use fm_color::NativeWorkingFrame;
use fm_compositor::{CompiledGrade, NativeGradeLut, SourceId};
use fm_engine::CompiledProjectGrades;
use fm_gpu::NativeTexture;
use fm_model::SceneLayerRef;
use fm_types::{InputId, SceneId};

use super::super::block_on;
use super::super::plan::{
    NativeAliasSource, NativeFeedFrames, NativeProjectPlan, NativeSceneExecution,
    NativeSceneSource, NativeVideoRoute,
};
use super::NativeMediaRuntime;
use super::render::NativeSourceRenderError;
use super::runtime::NativeMediaError;
use super::source::{NativeSourceRegistry, registry_frame};

/// The per-input and program grades (SW-019) of one engine revision, baked
/// and uploaded on the runtime's context by
/// [`NativeMediaRuntime::prepare_project_grades`].
///
/// Input grades colour each leaf input's frame wherever the project uses it
/// (Program/Preview mixes, scene layers, overlays, and Stinger media); scene
/// layer grades colour one layer after its source's input grade, inside its
/// scene composition (the compositor bakes and caches their LUTs); the
/// program grade colours each composed output after its overlays and before
/// Fade-to-Black. Identity grades are never uploaded.
#[derive(Clone, Debug, Default)]
pub struct NativeProjectGrades {
    pub(in crate::native_media) revision: Option<u64>,
    pub(in crate::native_media) inputs: BTreeMap<InputId, Arc<NativeGradeLut>>,
    /// Compiled grades of graded inputs, which a scene layer drawing a
    /// Scene input carries; [`NativeProjectPlan::set_grades`] keeps only
    /// Scene inputs'.
    pub(in crate::native_media) scene_inputs: BTreeMap<InputId, Arc<CompiledGrade>>,
    pub(in crate::native_media) layers: BTreeMap<SceneLayerRef, Arc<CompiledGrade>>,
    pub(in crate::native_media) program: Option<Arc<NativeGradeLut>>,
}

impl NativeProjectGrades {
    /// The engine revision these grades were prepared at, if any.
    #[must_use]
    pub const fn revision(&self) -> Option<u64> {
        self.revision
    }

    /// Whether no input, no scene layer, and no program grade applies.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.layers.is_empty() && self.program.is_none()
    }

    /// Scene layers with a non-identity grade.
    pub fn graded_layers(&self) -> impl Iterator<Item = SceneLayerRef> + '_ {
        self.layers.keys().copied()
    }

    /// Inputs with a prepared, non-identity grade.
    pub fn graded_inputs(&self) -> impl Iterator<Item = InputId> + '_ {
        self.inputs.keys().copied()
    }

    /// Whether a non-identity program grade applies.
    #[must_use]
    pub const fn has_program(&self) -> bool {
        self.program.is_some()
    }
}

impl PartialEq for NativeProjectGrades {
    /// Prepared grades are equal when they are the same uploads.
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.inputs.len() == other.inputs.len()
            && self
                .inputs
                .iter()
                .zip(&other.inputs)
                .all(|((left_id, left), (right_id, right))| {
                    left_id == right_id && Arc::ptr_eq(left, right)
                })
            && self.scene_inputs.len() == other.scene_inputs.len()
            && self.scene_inputs.iter().zip(&other.scene_inputs).all(
                |((left_id, left), (right_id, right))| {
                    left_id == right_id && Arc::ptr_eq(left, right)
                },
            )
            && self.layers.len() == other.layers.len()
            && self
                .layers
                .iter()
                .zip(&other.layers)
                .all(|((left_id, left), (right_id, right))| {
                    left_id == right_id && Arc::ptr_eq(left, right)
                })
            && match (&self.program, &other.program) {
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Eq for NativeProjectGrades {}

impl NativeMediaRuntime {
    /// Bakes and uploads the non-identity grades of `grades`, the compiled
    /// grades of engine `revision`, for [`NativeProjectPlan::set_grades`].
    ///
    /// # Errors
    ///
    /// Returns a mapped GPU upload failure.
    pub async fn prepare_project_grades(
        &self,
        revision: u64,
        grades: &CompiledProjectGrades,
    ) -> Result<NativeProjectGrades, NativeMediaError> {
        let mut prepared = NativeProjectGrades {
            revision: Some(revision),
            ..NativeProjectGrades::default()
        };
        for (&input, grade) in grades.inputs() {
            if let Some(lut) = self.grade_renderer.prepare(&self.context, grade).await? {
                prepared.inputs.insert(input, Arc::new(lut));
            }
        }
        prepared.scene_inputs.clone_from(grades.inputs());
        prepared.layers.clone_from(grades.layers());
        if let Some(grade) = grades.program() {
            prepared.program = self
                .grade_renderer
                .prepare(&self.context, grade)
                .await?
                .map(Arc::new);
        }
        Ok(prepared)
    }

    /// Synchronous wrapper for [`Self::prepare_project_grades`].
    ///
    /// # Errors
    ///
    /// Returns the same failures as [`Self::prepare_project_grades`].
    pub fn prepare_project_grades_blocking(
        &self,
        revision: u64,
        grades: &CompiledProjectGrades,
    ) -> Result<NativeProjectGrades, NativeMediaError> {
        block_on(self.prepare_project_grades(revision, grades))
    }

    /// Grades every leaf input this frame reads from `registry` (directly or
    /// through a required scene) that has a prepared input grade.
    ///
    /// A leaf that does not resolve is skipped here; the composition lookup
    /// reports its typed failure.
    pub(in crate::native_media) async fn grade_project_leaves(
        &self,
        registry: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        inputs: &[InputId],
        execution: &NativeSceneExecution,
        deadline: ClockTime,
    ) -> Result<BTreeMap<InputId, NativeTexture>, NativeSourceRenderError> {
        let mut graded = BTreeMap::new();
        if project.grades.inputs.is_empty() {
            return Ok(graded);
        }
        let direct = inputs
            .iter()
            .filter_map(|input| match project.video_route(*input) {
                Some(NativeVideoRoute::Leaf(leaf)) => Some(leaf),
                Some(NativeVideoRoute::Scene(_)) | None => None,
            });
        let scene_leaves = project
            .scenes
            .iter()
            .filter(|scene| execution.required.contains(&scene.id))
            .flat_map(|scene| scene.sources.iter())
            .filter_map(|(_, source)| match source {
                NativeSceneSource::Leaf(input)
                | NativeSceneSource::Alias {
                    source: NativeAliasSource::Leaf(input),
                    ..
                } => Some(*input),
                NativeSceneSource::Scene(_)
                | NativeSceneSource::Feed { .. }
                | NativeSceneSource::Alias { .. } => None,
            });
        let leaves = direct.chain(scene_leaves).collect::<BTreeSet<_>>();
        for leaf in leaves {
            let Some(lut) = project.grades.inputs.get(&leaf) else {
                continue;
            };
            let Ok(frame) = registry_frame(registry, leaf, deadline) else {
                continue;
            };
            let texture = self
                .grade_renderer
                .apply(&self.context, lut, frame.texture())
                .await
                .map_err(NativeSourceRenderError::Grade)?;
            graded.insert(leaf, texture);
        }
        Ok(graded)
    }

    /// Crops every alias whose concrete source is a leaf or feed among
    /// `inputs` into a full-frame texture (IN-024).
    pub(in crate::native_media) async fn render_alias_leaf_crops(
        &self,
        registry: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        inputs: &[InputId],
        deadline: ClockTime,
        feeds: NativeFeedFrames<'_>,
        graded: &mut BTreeMap<InputId, NativeTexture>,
    ) -> Result<(), NativeSourceRenderError> {
        for input in inputs {
            let Some(alias) = project.alias_crop(*input) else {
                continue;
            };
            if graded.contains_key(input) {
                continue;
            }
            let target = match alias.source {
                NativeAliasSource::Leaf(leaf) => graded
                    .get(&leaf)
                    .map_or_else(
                        || {
                            registry_frame(registry, leaf, deadline)
                                .map(NativeWorkingFrame::texture)
                        },
                        Ok,
                    )
                    .ok(),
                NativeAliasSource::Feed(feed) => feeds.get(feed),
                NativeAliasSource::Scene(_) => None,
            };
            let Some(target) = target else {
                continue;
            };
            let texture = self
                .crop_project_texture(
                    project.dimensions,
                    alias.crop,
                    project.alias_layer(*input).effects.as_slice(),
                    alias.mask,
                    alias.opacity,
                    true,
                    target,
                )
                .await?;
            graded.insert(*input, texture);
        }
        Ok(())
    }

    /// Crops every alias whose concrete source is a scene among `inputs`,
    /// after those scenes have rendered (IN-024).
    pub(in crate::native_media) async fn render_alias_scene_crops(
        &self,
        project: &NativeProjectPlan,
        inputs: &[InputId],
        scene_outputs: &BTreeMap<SceneId, (SourceId, NativeTexture)>,
        graded: &mut BTreeMap<InputId, NativeTexture>,
    ) -> Result<(), NativeSourceRenderError> {
        for input in inputs {
            let Some(alias) = project.alias_crop(*input) else {
                continue;
            };
            if graded.contains_key(input) {
                continue;
            }
            let NativeAliasSource::Scene(scene) = alias.source else {
                continue;
            };
            let Some((_, target)) = scene_outputs.get(&scene) else {
                continue;
            };
            let texture = self
                .crop_project_texture(
                    project.dimensions,
                    alias.crop,
                    project.alias_layer(*input).effects.as_slice(),
                    alias.mask,
                    alias.opacity,
                    true,
                    target,
                )
                .await?;
            graded.insert(*input, texture);
        }
        Ok(())
    }

    /// Grades each feed input's committed picture before Program, Preview,
    /// overlays, or a scene layer draws it (IN-025).
    pub(in crate::native_media) async fn grade_feed_inputs(
        &self,
        project: &NativeProjectPlan,
        inputs: &[InputId],
        execution: &NativeSceneExecution,
        feeds: NativeFeedFrames<'_>,
        graded: &mut BTreeMap<InputId, NativeTexture>,
    ) -> Result<(), NativeSourceRenderError> {
        let mut feed_inputs = inputs.to_vec();
        for scene in project
            .scenes
            .iter()
            .filter(|scene| execution.required.contains(&scene.id))
        {
            for (_, source) in &scene.sources {
                if let NativeSceneSource::Feed { input, .. } = source {
                    feed_inputs.push(*input);
                }
            }
        }
        feed_inputs.sort_unstable();
        feed_inputs.dedup();
        for input in &feed_inputs {
            if graded.contains_key(input) {
                continue;
            }
            let Some(feed) = project.feed(*input) else {
                continue;
            };
            let Some(lut) = project.grades.inputs.get(input) else {
                continue;
            };
            let Some(texture) = feeds.get(feed) else {
                continue;
            };
            let texture = self
                .grade_renderer
                .apply(&self.context, lut, texture)
                .await
                .map_err(NativeSourceRenderError::Grade)?;
            graded.insert(*input, texture);
        }
        Ok(())
    }

    /// Grades the composed scene of each Scene input among `inputs` that
    /// carries a prepared grade (SW-019), keyed by the Scene input, so
    /// Program, Preview, and overlays show the scene with its input's grade.
    pub(in crate::native_media) async fn grade_scene_inputs(
        &self,
        project: &NativeProjectPlan,
        inputs: &[InputId],
        scene_outputs: &BTreeMap<SceneId, (SourceId, NativeTexture)>,
        graded: &mut BTreeMap<InputId, NativeTexture>,
    ) -> Result<(), NativeSourceRenderError> {
        for &input in inputs {
            if graded.contains_key(&input) {
                continue;
            }
            let Some(NativeVideoRoute::Scene(scene)) = project.video_route(input) else {
                continue;
            };
            let (Some(lut), Some((_, composed))) =
                (project.grades.inputs.get(&input), scene_outputs.get(&scene))
            else {
                continue;
            };
            let texture = self
                .grade_renderer
                .apply(&self.context, lut, composed)
                .await
                .map_err(NativeSourceRenderError::Grade)?;
            graded.insert(input, texture);
        }
        Ok(())
    }
}
