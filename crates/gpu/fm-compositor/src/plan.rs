use core::fmt;
use std::sync::Arc;

use fm_grade::CompiledGrade;
use fm_video::{CropRect, Rgba8, Transform};

use crate::AlphaMode;
use crate::keying::{KeyFill, KeyRefinement, KeyRefinementError};
use crate::scene::{
    Effect, Key, OutputInclusion, OutputTarget, RectMask, SafeAreaGuide, Scene, SourceId,
    SourceLayer, is_premultiplied,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanLayer {
    source: SourceId,
    z: i32,
    transform: Transform,
    crop: Option<CropRect>,
    opacity: u8,
    alpha_mode: AlphaMode,
    mask: Option<RectMask>,
    key: Option<Key>,
    key_fill: Option<KeyFill>,
    key_refinement: Option<KeyRefinement>,
    effects: Vec<Effect>,
    grade: Option<Arc<CompiledGrade>>,
    layer_grade: Option<Arc<CompiledGrade>>,
    overlay_inclusion: Option<OutputInclusion>,
    inset_border_width: u32,
    rotation_millidegrees: i32,
    scene_index: usize,
}

impl PlanLayer {
    #[must_use]
    pub const fn source(&self) -> SourceId {
        self.source
    }

    #[must_use]
    pub const fn z(&self) -> i32 {
        self.z
    }

    #[must_use]
    pub const fn transform(&self) -> Transform {
        self.transform
    }

    #[must_use]
    pub const fn crop(&self) -> Option<CropRect> {
        self.crop
    }

    #[must_use]
    pub const fn opacity(&self) -> u8 {
        self.opacity
    }

    #[must_use]
    pub const fn alpha_mode(&self) -> AlphaMode {
        self.alpha_mode
    }

    #[must_use]
    pub const fn mask(&self) -> Option<RectMask> {
        self.mask
    }

    #[must_use]
    pub const fn key(&self) -> Option<Key> {
        self.key
    }

    #[must_use]
    pub const fn key_fill(&self) -> Option<KeyFill> {
        self.key_fill
    }

    #[must_use]
    pub const fn key_refinement(&self) -> Option<KeyRefinement> {
        self.key_refinement
    }

    #[must_use]
    pub fn effects(&self) -> &[Effect] {
        &self.effects
    }

    /// The layer's colour grade, applied after its effects.
    #[must_use]
    pub const fn grade(&self) -> Option<&Arc<CompiledGrade>> {
        self.grade.as_ref()
    }

    /// The layer's own grade (a scene layer grade), applied after
    /// [`Self::grade`].
    #[must_use]
    pub const fn layer_grade(&self) -> Option<&Arc<CompiledGrade>> {
        self.layer_grade.as_ref()
    }

    /// The grades that change pixels, in order (the source grade, then the
    /// layer grade); identity grades are skipped.
    pub(crate) fn active_grades(&self) -> impl Iterator<Item = &CompiledGrade> + '_ {
        self.grade
            .as_deref()
            .into_iter()
            .chain(self.layer_grade.as_deref())
            .filter(|grade| !grade.is_identity())
    }

    #[must_use]
    pub const fn overlay_inclusion(&self) -> Option<OutputInclusion> {
        self.overlay_inclusion
    }

    #[must_use]
    pub const fn inset_border_width(&self) -> u32 {
        self.inset_border_width
    }

    /// The clockwise rotation about the footprint centre, in millidegrees
    /// (see [`crate::SourceLayer::with_rotation_millidegrees`]).
    #[must_use]
    pub const fn rotation_millidegrees(&self) -> i32 {
        self.rotation_millidegrees
    }

    /// Whether the layer is drawn tilted: a rotation that is not a whole
    /// turn.
    #[must_use]
    pub fn is_tilted(&self) -> bool {
        i64::from(self.rotation_millidegrees).rem_euclid(fm_animation::FULL_TURN_MILLIDEGREES) != 0
    }

    #[must_use]
    pub const fn scene_index(&self) -> usize {
        self.scene_index
    }

    /// `inner` (the only layer of a nested scene this layer draws) moved into
    /// this layer's scene: it keeps this layer's stacking position and
    /// overlay routing and lands at the summed translation.
    pub(crate) fn hoisted_through(
        &self,
        inner: &Self,
        translation_x: i32,
        translation_y: i32,
    ) -> Self {
        let mut layer = inner.clone();
        layer.transform.translation_x = translation_x;
        layer.transform.translation_y = translation_y;
        layer.z = self.z;
        layer.scene_index = self.scene_index;
        layer.overlay_inclusion = self.overlay_inclusion;
        layer
    }
}

/// Immutable, validated work description suitable for a CPU or GPU backend.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompositionPlan {
    width: u32,
    height: u32,
    background: Rgba8,
    target: OutputTarget,
    layers: Vec<PlanLayer>,
    safe_areas: Vec<SafeAreaGuide>,
}

impl CompositionPlan {
    pub const MAX_LAYERS: usize = 64;
    pub const MAX_EFFECTS_PER_LAYER: usize = 16;
    pub const MAX_EFFECT_PARAMETERS: usize = 32;
    pub const MAX_EFFECT_NAME_BYTES: usize = 64;
    pub const MAX_SAFE_AREAS: usize = 16;

    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub const fn background(&self) -> Rgba8 {
        self.background
    }

    #[must_use]
    pub const fn target(&self) -> OutputTarget {
        self.target
    }

    #[must_use]
    pub fn layers(&self) -> &[PlanLayer] {
        &self.layers
    }

    #[must_use]
    pub fn safe_areas(&self) -> &[SafeAreaGuide] {
        &self.safe_areas
    }

    /// The same plan with its layers replaced by an equally ordered list.
    pub(crate) fn with_layers(&self, layers: Vec<PlanLayer>) -> Self {
        Self {
            layers,
            ..self.clone()
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReportEntry {
    IncludedLayer {
        scene_index: usize,
        plan_index: usize,
    },
    DisabledLayer {
        scene_index: usize,
    },
    OverlayExcluded {
        scene_index: usize,
        target: OutputTarget,
    },
    SafeAreasIncluded {
        count: usize,
    },
    SafeAreasOmitted {
        count: usize,
        target: OutputTarget,
    },
    /// The scene's guides were explicitly routed onto a non-operator target
    /// ([`GuideRouting::Explicit`]).
    SafeAreasRouted {
        count: usize,
        target: OutputTarget,
    },
}

/// Which targets a compiled plan draws a scene's safe-area guides on.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GuideRouting {
    /// Only [`OutputTarget::Operator`] draws guides; every other target omits
    /// them. This is the default and what [`compile_scene`] uses.
    #[default]
    OperatorOnly,
    /// Every target draws the guides: the explicit opt-in that burns the
    /// selected guides into Program, recordings, streams, and outputs.
    Explicit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompilationReport {
    entries: Vec<ReportEntry>,
    scene_layers: usize,
    planned_layers: usize,
}

impl CompilationReport {
    #[must_use]
    pub fn entries(&self) -> &[ReportEntry] {
        &self.entries
    }

    #[must_use]
    pub const fn scene_layers(&self) -> usize {
        self.scene_layers
    }

    #[must_use]
    pub const fn planned_layers(&self) -> usize {
        self.planned_layers
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlanError {
    TooManyLayers {
        actual: usize,
        maximum: usize,
    },
    ZeroTransformWidth {
        layer: usize,
    },
    ZeroTransformHeight {
        layer: usize,
    },
    InvalidCrop {
        layer: usize,
    },
    InvalidMask {
        layer: usize,
    },
    TooManyEffects {
        layer: usize,
        actual: usize,
        maximum: usize,
    },
    EmptyEffectName {
        layer: usize,
        effect: usize,
    },
    EffectNameTooLong {
        layer: usize,
        effect: usize,
        actual: usize,
        maximum: usize,
    },
    TooManyEffectParameters {
        layer: usize,
        effect: usize,
        actual: usize,
        maximum: usize,
    },
    TooManySafeAreas {
        actual: usize,
        maximum: usize,
    },
    InvalidSafeArea {
        guide: usize,
    },
    SafeAreaColorNotPremultiplied {
        guide: usize,
    },
    ConflictingKeys {
        layer: usize,
    },
    KeyRefinementWithoutKey {
        layer: usize,
    },
    InvalidKeyRefinement {
        layer: usize,
        reason: KeyRefinementError,
    },
}

impl fmt::Display for PlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyLayers { actual, maximum } => {
                write!(
                    formatter,
                    "composition has {actual} active layers; maximum is {maximum}"
                )
            }
            Self::ZeroTransformWidth { layer } => {
                write!(formatter, "layer {layer} transform width must be nonzero")
            }
            Self::ZeroTransformHeight { layer } => {
                write!(formatter, "layer {layer} transform height must be nonzero")
            }
            Self::InvalidCrop { layer } => write!(formatter, "layer {layer} has an invalid crop"),
            Self::InvalidMask { layer } => write!(formatter, "layer {layer} has an invalid mask"),
            Self::TooManyEffects {
                layer,
                actual,
                maximum,
            } => write!(
                formatter,
                "layer {layer} has {actual} effects; maximum is {maximum}"
            ),
            Self::EmptyEffectName { layer, effect } => {
                write!(formatter, "layer {layer} effect {effect} has an empty name")
            }
            Self::EffectNameTooLong {
                layer,
                effect,
                actual,
                maximum,
            } => write!(
                formatter,
                "layer {layer} effect {effect} name has {actual} bytes; maximum is {maximum}"
            ),
            Self::TooManyEffectParameters {
                layer,
                effect,
                actual,
                maximum,
            } => write!(
                formatter,
                "layer {layer} effect {effect} has {actual} parameters; maximum is {maximum}"
            ),
            Self::TooManySafeAreas { actual, maximum } => write!(
                formatter,
                "scene has {actual} safe-area guides; maximum is {maximum}"
            ),
            Self::InvalidSafeArea { guide } => {
                write!(formatter, "safe-area guide {guide} is invalid")
            }
            Self::SafeAreaColorNotPremultiplied { guide } => write!(
                formatter,
                "safe-area guide {guide} color is not premultiplied"
            ),
            Self::ConflictingKeys { layer } => write!(
                formatter,
                "layer {layer} has both a key and a key/fill source"
            ),
            Self::KeyRefinementWithoutKey { layer } => write!(
                formatter,
                "layer {layer} has a key refinement without a key or key/fill source"
            ),
            Self::InvalidKeyRefinement { layer, reason } => {
                write!(
                    formatter,
                    "layer {layer} key refinement is invalid: {reason}"
                )
            }
        }
    }
}

impl std::error::Error for PlanError {}

/// Compiles a scene into a stable, bounded plan for one output target.
///
/// Disabled layers and overlays excluded from `target` are reported but do not
/// consume plan capacity. Equal z values preserve scene order.
///
/// # Errors
/// Returns a typed error if any retained operation is malformed or exceeds a limit.
pub fn compile_scene(
    scene: &Scene,
    target: OutputTarget,
) -> Result<(CompositionPlan, CompilationReport), PlanError> {
    compile_scene_routed(scene, target, GuideRouting::OperatorOnly)
}

/// Compiles a scene like [`compile_scene`], with explicit control over which
/// targets draw the scene's safe-area guides.
///
/// [`GuideRouting::OperatorOnly`] keeps guides on the operator plan alone.
/// [`GuideRouting::Explicit`] additionally retains them for every other
/// target and reports [`ReportEntry::SafeAreasRouted`]; the native GPU
/// compositor still refuses such a plan with a typed error rather than
/// dropping the guides.
///
/// # Errors
/// Returns a typed error if any retained operation is malformed or exceeds a limit.
pub fn compile_scene_routed(
    scene: &Scene,
    target: OutputTarget,
    routing: GuideRouting,
) -> Result<(CompositionPlan, CompilationReport), PlanError> {
    validate_safe_areas(scene)?;

    let mut retained = Vec::new();
    let mut entries = Vec::new();
    for (scene_index, layer) in scene.layers().iter().enumerate() {
        if !layer.enabled() {
            entries.push(ReportEntry::DisabledLayer { scene_index });
            continue;
        }
        if layer
            .overlay_inclusion()
            .is_some_and(|inclusion| !inclusion.includes(target))
        {
            entries.push(ReportEntry::OverlayExcluded {
                scene_index,
                target,
            });
            continue;
        }
        validate_layer(scene_index, layer)?;
        retained.push((scene_index, layer));
    }
    if retained.len() > CompositionPlan::MAX_LAYERS {
        return Err(PlanError::TooManyLayers {
            actual: retained.len(),
            maximum: CompositionPlan::MAX_LAYERS,
        });
    }

    retained.sort_by_key(|(scene_index, layer)| (layer.z(), *scene_index));
    let layers = retained
        .into_iter()
        .enumerate()
        .map(|(plan_index, (scene_index, layer))| {
            entries.push(ReportEntry::IncludedLayer {
                scene_index,
                plan_index,
            });
            PlanLayer {
                source: layer.source(),
                z: layer.z(),
                transform: layer.transform(),
                crop: layer.crop(),
                opacity: layer.opacity(),
                alpha_mode: layer.alpha_mode(),
                mask: layer.mask(),
                key: layer.key(),
                key_fill: layer.key_fill(),
                key_refinement: layer.key_refinement(),
                effects: layer.effects().to_vec(),
                grade: layer.grade().cloned(),
                layer_grade: layer.layer_grade().cloned(),
                overlay_inclusion: layer.overlay_inclusion(),
                inset_border_width: layer.inset_border_width(),
                rotation_millidegrees: layer.rotation_millidegrees(),
                scene_index,
            }
        })
        .collect::<Vec<_>>();

    let safe_areas = if target == OutputTarget::Operator {
        entries.push(ReportEntry::SafeAreasIncluded {
            count: scene.safe_areas().len(),
        });
        scene.safe_areas().to_vec()
    } else if routing == GuideRouting::Explicit {
        entries.push(ReportEntry::SafeAreasRouted {
            count: scene.safe_areas().len(),
            target,
        });
        scene.safe_areas().to_vec()
    } else {
        entries.push(ReportEntry::SafeAreasOmitted {
            count: scene.safe_areas().len(),
            target,
        });
        Vec::new()
    };
    let report = CompilationReport {
        entries,
        scene_layers: scene.layers().len(),
        planned_layers: layers.len(),
    };
    Ok((
        CompositionPlan {
            width: scene.width(),
            height: scene.height(),
            background: scene.background(),
            target,
            layers,
            safe_areas,
        },
        report,
    ))
}

fn validate_layer(index: usize, layer: &SourceLayer) -> Result<(), PlanError> {
    if layer.transform().scale_width == 0 {
        return Err(PlanError::ZeroTransformWidth { layer: index });
    }
    if layer.transform().scale_height == 0 {
        return Err(PlanError::ZeroTransformHeight { layer: index });
    }
    if layer.crop().is_some_and(|crop| {
        crop.width == 0
            || crop.height == 0
            || crop.x.checked_add(crop.width).is_none()
            || crop.y.checked_add(crop.height).is_none()
    }) {
        return Err(PlanError::InvalidCrop { layer: index });
    }
    if layer.mask().is_some_and(|mask| {
        mask.width == 0
            || mask.height == 0
            || mask.x.checked_add(mask.width).is_none()
            || mask.y.checked_add(mask.height).is_none()
    }) {
        return Err(PlanError::InvalidMask { layer: index });
    }
    if layer.key().is_some() && layer.key_fill().is_some() {
        return Err(PlanError::ConflictingKeys { layer: index });
    }
    if let Some(refinement) = layer.key_refinement() {
        if layer.key().is_none() && layer.key_fill().is_none() {
            return Err(PlanError::KeyRefinementWithoutKey { layer: index });
        }
        refinement
            .validate()
            .map_err(|reason| PlanError::InvalidKeyRefinement {
                layer: index,
                reason,
            })?;
    }
    if layer.effects().len() > CompositionPlan::MAX_EFFECTS_PER_LAYER {
        return Err(PlanError::TooManyEffects {
            layer: index,
            actual: layer.effects().len(),
            maximum: CompositionPlan::MAX_EFFECTS_PER_LAYER,
        });
    }
    for (effect_index, effect) in layer.effects().iter().enumerate() {
        if effect.name().is_empty() {
            return Err(PlanError::EmptyEffectName {
                layer: index,
                effect: effect_index,
            });
        }
        if effect.name().len() > CompositionPlan::MAX_EFFECT_NAME_BYTES {
            return Err(PlanError::EffectNameTooLong {
                layer: index,
                effect: effect_index,
                actual: effect.name().len(),
                maximum: CompositionPlan::MAX_EFFECT_NAME_BYTES,
            });
        }
        if effect.parameters().len() > CompositionPlan::MAX_EFFECT_PARAMETERS {
            return Err(PlanError::TooManyEffectParameters {
                layer: index,
                effect: effect_index,
                actual: effect.parameters().len(),
                maximum: CompositionPlan::MAX_EFFECT_PARAMETERS,
            });
        }
    }
    Ok(())
}

fn validate_safe_areas(scene: &Scene) -> Result<(), PlanError> {
    if scene.safe_areas().len() > CompositionPlan::MAX_SAFE_AREAS {
        return Err(PlanError::TooManySafeAreas {
            actual: scene.safe_areas().len(),
            maximum: CompositionPlan::MAX_SAFE_AREAS,
        });
    }
    for (index, guide) in scene.safe_areas().iter().enumerate() {
        let valid = guide.width > 0
            && guide.height > 0
            && guide
                .x
                .checked_add(guide.width)
                .is_some_and(|right| right <= scene.width())
            && guide
                .y
                .checked_add(guide.height)
                .is_some_and(|bottom| bottom <= scene.height());
        if !valid {
            return Err(PlanError::InvalidSafeArea { guide: index });
        }
        if !is_premultiplied(guide.color) {
            return Err(PlanError::SafeAreaColorNotPremultiplied { guide: index });
        }
    }
    Ok(())
}
