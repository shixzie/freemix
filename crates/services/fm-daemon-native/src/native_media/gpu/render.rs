//! Native project rendering: mix/FTB plans, logical outputs, overlays, and
//! Program readback.

use std::{collections::BTreeMap, error::Error, fmt, num::NonZeroU32};

use fm_clock::ClockTime;
use fm_color::{NativeSdrOutputTransform, NativeWorkingFrame};
use fm_compositor::{
    CompositionPlan, Effect as CompositorEffect, FadeToBlackPlan, FadeToBlackPlanError,
    FadeToBlackPosition as CompositorFadeToBlackPosition, FitPolicy, GridCell, GridLayout,
    MultiviewDefinition, MultiviewOverlayState, MultiviewSource, MultiviewSourceFrame,
    MultiviewView, NativeCompositionError, NativeFadeToBlackError, NativeGradeError,
    NativeSourceFrame, NativeStingerError, NativeTransitionError, OutputTarget, PlanError,
    RectMask as CompositorRectMask, Rgba8 as CompositorRgba8, Rotation as CompositorRotation,
    Scene as CompositorScene, SourceId, SourceLayer, StingerFramePlan, StingerPlanError, Transform,
    TransitionError, TransitionKind, TransitionPlan, compile_grid_scene_fitted,
    compile_multiview_scene_fitted, compile_scene, plan_grid, plan_multiview_view,
};
use fm_engine::FrameResult;
use fm_gpu::{
    DiagnosticReadback, NativeAdapterInfo, NativeGpuError, NativePendingReadback,
    NativeReadbackPoll, NativeTexture, NativeTextureReadback,
};
use fm_model::MAX_SECONDARY_MIXES;
use fm_overlay_layout::{overlay_border_width, overlay_transform};
use fm_switcher::{
    BackgroundPlan, CellFeed, FadeToBlackFrame, FadeToBlackPosition, FeedLayer, MixBankFrame,
    MixId, MixLayer, OutputRenderPlan, OutputVideo, OverlayBorderPreset, OverlayPositionPreset,
    ProgramFrame, TransitionKind as SwitcherTransitionKind,
};
use fm_types::{InputId, OutputId, SceneId, VideoDimensions};

use super::super::block_on;
use super::super::plan::{
    NativeAliasSource, NativeFeedFrames, NativeProjectPlan, NativeSceneExecution,
    NativeSceneGrades, NativeSceneSource, NativeVideoRoute,
};
use super::NativeMediaRuntime;
use super::runtime::NativeMediaError;
use super::source::{
    CapturedStill, NativeSourcePlayback, NativeSourceRegistry, leaf_texture, project_texture,
    registry_frame, registry_stinger_frame,
};

/// Either a borrowed Program/input texture or a texture this pass owns.
pub(in crate::native_media) enum LogicalBase<'a> {
    Borrowed(&'a NativeTexture),
    Owned(NativeTexture),
}

impl LogicalBase<'_> {
    pub(in crate::native_media) const fn as_ref(&self) -> &NativeTexture {
        match self {
            Self::Borrowed(texture) => texture,
            Self::Owned(texture) => texture,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) enum NativeOverlaySource {
    Input(InputId),
    /// Another mix's current Program picture (IN-023 overlay routing).
    Mix(fm_switcher::MixId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) struct NativeProgramOverlay {
    pub(in crate::native_media) source: NativeOverlaySource,
    pub(in crate::native_media) opacity: u8,
    pub(in crate::native_media) position: OverlayPositionPreset,
    pub(in crate::native_media) border: OverlayBorderPreset,
    /// A motion transition in flight (SW-005): the layer is drawn alone over
    /// transparency, moved by the compositor transition, then composed.
    pub(in crate::native_media) motion: Option<fm_switcher::OverlayMotion>,
}

/// One overlay layer resolved for a logical output (SW-012).
pub(in crate::native_media) fn plan_overlay(
    layer: &fm_switcher::OverlayLayer,
) -> Option<NativeProgramOverlay> {
    let source = match layer.source {
        fm_switcher::MixLayer::Input(input) => NativeOverlaySource::Input(input),
        fm_switcher::MixLayer::Mix { mix, .. } => NativeOverlaySource::Mix(mix),
        fm_switcher::MixLayer::Black => return None,
    };
    Some(NativeProgramOverlay {
        source,
        opacity: layer.opacity,
        position: layer.position,
        border: layer.border,
        motion: layer.motion,
    })
}

/// Whether `background` is exactly the frame's Program transition, which the
/// shared Program base already renders.
pub(in crate::native_media) fn is_program_background(
    background: &BackgroundPlan,
    program: ProgramFrame,
) -> bool {
    feed_input(background.primary) == Some(program.primary)
        && background.secondary.and_then(feed_input) == program.secondary
        && background.transition_kind == program.transition_kind
        && background.mix_numerator == program.mix_numerator
        && background.mix_denominator == program.mix_denominator
}

/// The Fade-to-Black interval a logical output's plan carries (SW-012): only
/// a Program background follows the global fade; a settled input, Preview,
/// mix, or multiview plan is live.
pub(in crate::native_media) fn logical_output_fade_to_black(
    plan: &OutputRenderPlan,
    frame: &FrameResult,
) -> FadeToBlackFrame {
    let position = match &plan.video {
        OutputVideo::Background(background) => background.fade_to_black,
        OutputVideo::MultiView(_) => FadeToBlackPosition::LIVE,
    };
    if position == FadeToBlackPosition::LIVE {
        FadeToBlackFrame::LIVE
    } else {
        frame.fade_to_black_for(plan.output)
    }
}

/// The single settled input a logical output shows, if its background is one
/// unfaded, untransitioned input layer.
pub(in crate::native_media) const fn settled_input(background: &BackgroundPlan) -> Option<InputId> {
    if background.secondary.is_some() || background.transition_kind.is_some() {
        return None;
    }
    feed_input(background.primary)
}

pub(in crate::native_media) const fn feed_input(layer: FeedLayer) -> Option<InputId> {
    match layer {
        FeedLayer::Input(input) => Some(input),
        FeedLayer::Mix { .. } | FeedLayer::Black => None,
    }
}

pub(in crate::native_media) const fn mix_feed_layer(layer: fm_switcher::MixLayer) -> FeedLayer {
    match layer {
        fm_switcher::MixLayer::Input(input) => FeedLayer::Input(input),
        fm_switcher::MixLayer::Mix { mix, frame } => FeedLayer::Mix { mix, frame },
        fm_switcher::MixLayer::Black => FeedLayer::Black,
    }
}

/// The identity of one logical-output `MultiView` cell feed (SW-012), used to
/// bind one GPU source per distinct texture.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::native_media) enum LogicalCellFeed {
    Program,
    Input(InputId),
    Output(OutputId),
    Mix(MixId),
    /// A rendered background that is not one shared feed.
    Composite(usize),
}

/// Either a borrowed cell texture or one this pass rendered.
pub(in crate::native_media) enum LogicalCellTexture<'a> {
    Borrowed(&'a NativeTexture),
    Owned(NativeTexture),
}

impl LogicalCellTexture<'_> {
    pub(in crate::native_media) const fn as_ref(&self) -> &NativeTexture {
        match self {
            Self::Borrowed(texture) => texture,
            Self::Owned(texture) => texture,
        }
    }
}

/// Either a borrowed project texture or one this pass rendered for an SW-011
/// multiview display cell.
pub(in crate::native_media) enum MultiviewCellTexture<'a> {
    Borrowed(&'a NativeTexture),
    Owned(NativeTexture),
}

impl MultiviewCellTexture<'_> {
    pub(in crate::native_media) const fn as_ref(&self) -> &NativeTexture {
        match self {
            Self::Borrowed(texture) => texture,
            Self::Owned(texture) => texture,
        }
    }
}

/// Collects every input a display multiview request draws, so the shared
/// project pass renders their scene/alias textures before composing the grid.
pub(in crate::native_media) fn collect_display_multiview_inputs(
    request: &NativeDisplayMultiviewRequest,
    project: &NativeProjectPlan,
    frame: &FrameResult,
    inputs: &mut Vec<InputId>,
) {
    let dimensions = project.dimensions();
    let Ok(plan) = plan_multiview_view(
        &request.definition,
        request.view,
        dimensions.width(),
        dimensions.height(),
    ) else {
        return;
    };
    for cell in plan.cells() {
        match cell.source {
            MultiviewSource::Program => {}
            MultiviewSource::Preview => inputs.push(request.preview),
            MultiviewSource::Input(input) => inputs.push(input),
            MultiviewSource::Mix(mix) => {
                collect_multiview_mix_inputs(mix, &frame.secondary_mixes, inputs);
            }
        }
    }
}

pub(in crate::native_media) fn collect_multiview_mix_inputs(
    mix: u8,
    bank: &MixBankFrame,
    inputs: &mut Vec<InputId>,
) {
    if mix == fm_model::MAIN_MIX_NUMBER {
        return;
    }
    let Some(mut current) = fm_switcher::MixId::new(mix) else {
        return;
    };
    let mut seen = Vec::new();
    loop {
        if seen.contains(&current) || seen.len() > MAX_SECONDARY_MIXES {
            return;
        }
        let Some(mix_frame) = bank.mix(current) else {
            return;
        };
        match mix_frame.primary {
            MixLayer::Input(input) => {
                inputs.push(input);
                return;
            }
            MixLayer::Black => return,
            MixLayer::Mix { mix: next, .. } => {
                seen.push(current);
                current = next;
            }
        }
    }
}

/// The compositor transition that moves an overlay layer; `None` for Cut
/// and Fade, which are opacity changes rather than motion.
pub(in crate::native_media) const fn overlay_motion_kind(
    kind: fm_switcher::OverlayTransitionKind,
) -> Option<TransitionKind> {
    use fm_switcher::OverlayTransitionKind as Overlay;
    Some(match kind {
        Overlay::Wipe => TransitionKind::Wipe,
        Overlay::VerticalWipe => TransitionKind::VerticalWipe,
        Overlay::Slide => TransitionKind::Slide,
        Overlay::VerticalSlide => TransitionKind::VerticalSlide,
        Overlay::Zoom => TransitionKind::Zoom,
        Overlay::Fly => TransitionKind::Fly,
        Overlay::FlyRotate => TransitionKind::FlyRotate,
        Overlay::Cube => TransitionKind::Cube,
        Overlay::CubeZoom => TransitionKind::CubeZoom,
        Overlay::CrossZoom => TransitionKind::CrossZoom,
        Overlay::Merge => TransitionKind::Merge,
        Overlay::Cut | Overlay::Fade => return None,
    })
}

/// One independently realized, GPU-resident project output.
pub struct NativeOutputFrame {
    output: OutputId,
    texture: NativeTexture,
}

impl NativeOutputFrame {
    /// Returns the project output owning this realization.
    #[must_use]
    pub const fn output(&self) -> OutputId {
        self.output
    }

    /// Returns the opaque native texture for presentation or encoding.
    #[must_use]
    pub const fn texture(&self) -> &NativeTexture {
        &self.texture
    }
}

/// One SW-011 display multiview view to render in the shared native project
/// output pass: the persisted definition, the routed view, its resolved
/// overlay state, and the current Preview input for its Preview cell.
#[derive(Clone, Debug)]
pub struct NativeDisplayMultiviewRequest {
    pub definition: MultiviewDefinition,
    pub view: MultiviewView,
    pub overlays: MultiviewOverlayState,
    pub preview: InputId,
}

/// One frame's unified project outputs and SW-011 display multiview views.
pub struct NativeProjectRenderOutcome {
    /// The unbound Program texture when the project declares no outputs.
    pub unbound_program: Option<NativeTexture>,
    /// Configured project outputs in project order.
    pub outputs: Vec<NativeOutputFrame>,
    /// Display multiview slot views in `[slot 1 multiview, slot 1 confidence,
    /// slot 2 multiview, slot 2 confidence]` order.
    pub multiviews: [Option<NativeTexture>; 4],
}

impl NativeProjectRenderOutcome {
    /// The Program picture realized by this pass: the first configured
    /// project output, or the unbound Program texture for a headless project.
    #[must_use]
    pub fn program_texture(&self) -> Option<&NativeTexture> {
        self.outputs
            .first()
            .map(NativeOutputFrame::texture)
            .or(self.unbound_program.as_ref())
    }
}

/// Render failures against an authoritative source-ring registry.
#[derive(Debug)]
pub enum NativeSourceRenderError {
    MissingSource {
        input: InputId,
    },
    DimensionMismatch {
        input: InputId,
        expected_width: u32,
        expected_height: u32,
        actual_width: u32,
        actual_height: u32,
    },
    MissingTransitionKind,
    MissingStingerConfiguration(fm_switcher::StingerSlotId),
    StingerSourceNotPreloaded {
        input: InputId,
    },
    /// A logical output selects a feed the native path cannot render yet.
    UnsupportedOutputFeed {
        output: Option<OutputId>,
    },
    /// A logical-output feed named a secondary mix the frame does not carry
    /// (IN-023).
    MissingSecondaryMix(fm_switcher::MixId),
    /// A secondary mix (transitively) reads itself in one frame (IN-023).
    SecondaryMixCycle(fm_switcher::MixId),
    /// A logical output's `MultiView` read an output texture that was not
    /// rendered first.
    MissingOutputTexture {
        output: OutputId,
    },
    /// A logical output's `MultiView` grid could not be compiled.
    InvalidOutputComposition(PlanError),
    UnsupportedTransition(SwitcherTransitionKind),
    InvalidMix(TransitionError),
    InvalidStinger(StingerPlanError),
    ResourceBounds,
    ConcurrentProjectRender,
    Completion(NativeGpuError),
    SceneCompositor(NativeCompositionError),
    Compositor(NativeTransitionError),
    Stinger(NativeStingerError),
    InvalidFadeToBlack(FadeToBlackPlanError),
    FadeToBlack(NativeFadeToBlackError),
    Grade(NativeGradeError),
}

impl fmt::Display for NativeSourceRenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSource { input } => write!(formatter, "source {input} is not registered"),
            Self::DimensionMismatch {
                input,
                expected_width,
                expected_height,
                actual_width,
                actual_height,
            } => write!(
                formatter,
                "source {input} texture dimensions {actual_width}x{actual_height} do not match registry dimensions {expected_width}x{expected_height}"
            ),
            Self::MissingTransitionKind => {
                formatter.write_str("program-frame transition kind is missing")
            }
            Self::MissingStingerConfiguration(slot) => {
                write!(
                    formatter,
                    "native project has no configuration for Stinger slot {}",
                    slot.number()
                )
            }
            Self::StingerSourceNotPreloaded { input } => {
                write!(
                    formatter,
                    "native Stinger source {input} is not pinned for clip-local playback"
                )
            }
            Self::UnsupportedOutputFeed { output } => match output {
                Some(output) => write!(
                    formatter,
                    "native project output {output} selects a logical-output feed that is not realized yet"
                ),
                None => formatter.write_str(
                    "native unbound output selects a logical-output feed that is not realized yet",
                ),
            },
            Self::MissingSecondaryMix(mix) => write!(
                formatter,
                "native logical output reads {mix}, which this frame does not carry"
            ),
            Self::SecondaryMixCycle(mix) => {
                write!(formatter, "native secondary mix {mix} reads itself")
            }
            Self::MissingOutputTexture { output } => write!(
                formatter,
                "native logical output {output} was not rendered before its MultiView reader"
            ),
            Self::InvalidOutputComposition(error) => {
                write!(
                    formatter,
                    "native logical-output MultiView composition failed: {error}"
                )
            }
            Self::UnsupportedTransition(kind) => {
                write!(formatter, "native transition {kind:?} is not supported")
            }
            Self::InvalidMix(error) => write!(formatter, "program-frame mix is invalid: {error}"),
            Self::InvalidStinger(error) => {
                write!(formatter, "program-frame Stinger is invalid: {error}")
            }
            Self::ResourceBounds => {
                formatter.write_str("native scene execution exceeded planned resource bounds")
            }
            Self::ConcurrentProjectRender => {
                formatter.write_str("native project rendering is already in progress")
            }
            Self::Completion(error) => {
                write!(formatter, "native project completion failed: {error}")
            }
            Self::SceneCompositor(error) => {
                write!(formatter, "native scene composition failed: {error}")
            }
            Self::Compositor(error) => write!(formatter, "native composition failed: {error}"),
            Self::Stinger(error) => write!(formatter, "native Stinger rendering failed: {error}"),
            Self::InvalidFadeToBlack(error) => {
                write!(formatter, "native Fade-to-Black plan is invalid: {error}")
            }
            Self::FadeToBlack(error) => {
                write!(formatter, "native Fade-to-Black rendering failed: {error}")
            }
            Self::Grade(error) => write!(formatter, "native colour grading failed: {error}"),
        }
    }
}

impl Error for NativeSourceRenderError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidMix(error) => Some(error),
            Self::InvalidStinger(error) => Some(error),
            Self::InvalidOutputComposition(error) => Some(error),
            Self::Completion(error) => Some(error),
            Self::SceneCompositor(error) => Some(error),
            Self::Compositor(error) => Some(error),
            Self::Stinger(error) => Some(error),
            Self::InvalidFadeToBlack(error) => Some(error),
            Self::FadeToBlack(error) => Some(error),
            Self::Grade(error) => Some(error),
            Self::MissingSource { .. }
            | Self::DimensionMismatch { .. }
            | Self::MissingTransitionKind
            | Self::MissingStingerConfiguration(_)
            | Self::StingerSourceNotPreloaded { .. }
            | Self::UnsupportedOutputFeed { .. }
            | Self::MissingSecondaryMix(_)
            | Self::SecondaryMixCycle(_)
            | Self::MissingOutputTexture { .. }
            | Self::ResourceBounds
            | Self::ConcurrentProjectRender
            | Self::UnsupportedTransition(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) struct NativeMixPlan {
    pub(in crate::native_media) primary: InputId,
    pub(in crate::native_media) secondary: InputId,
    pub(in crate::native_media) transition: TransitionPlan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) struct NativeStingerMixPlan {
    pub(in crate::native_media) program: InputId,
    pub(in crate::native_media) preview: InputId,
    pub(in crate::native_media) media: InputId,
    pub(in crate::native_media) frame: StingerFramePlan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) enum NativeProjectMixPlan {
    Transition(NativeMixPlan),
    Stinger(NativeStingerMixPlan),
}

/// The compositor kind that draws a switcher mix; `None` for a Stinger,
/// which the native path composes from its own plan.
pub(in crate::native_media) const fn compositor_transition_kind(
    kind: SwitcherTransitionKind,
) -> Option<TransitionKind> {
    Some(match kind {
        SwitcherTransitionKind::Fade => TransitionKind::Fade,
        SwitcherTransitionKind::AlphaFade => TransitionKind::AlphaFade,
        SwitcherTransitionKind::Wipe => TransitionKind::Wipe,
        SwitcherTransitionKind::VerticalWipe => TransitionKind::VerticalWipe,
        SwitcherTransitionKind::Slide => TransitionKind::Slide,
        SwitcherTransitionKind::VerticalSlide => TransitionKind::VerticalSlide,
        SwitcherTransitionKind::Zoom => TransitionKind::Zoom,
        SwitcherTransitionKind::Fly => TransitionKind::Fly,
        SwitcherTransitionKind::FlyRotate => TransitionKind::FlyRotate,
        SwitcherTransitionKind::Cube => TransitionKind::Cube,
        SwitcherTransitionKind::CubeZoom => TransitionKind::CubeZoom,
        SwitcherTransitionKind::CrossZoom => TransitionKind::CrossZoom,
        SwitcherTransitionKind::Merge => TransitionKind::Merge,
        SwitcherTransitionKind::Stinger(_) => return None,
    })
}

pub(in crate::native_media) fn native_mix_plan(
    program: ProgramFrame,
) -> Result<NativeMixPlan, NativeSourceRenderError> {
    let (secondary, transition) = match program.secondary {
        Some(secondary) if secondary != program.primary => {
            let kind = match program.transition_kind {
                Some(kind) => compositor_transition_kind(kind)
                    .ok_or(NativeSourceRenderError::UnsupportedTransition(kind))?,
                None => return Err(NativeSourceRenderError::MissingTransitionKind),
            };
            (
                secondary,
                TransitionPlan::compile(kind, program.mix_numerator, program.mix_denominator)
                    .map_err(NativeSourceRenderError::InvalidMix)?,
            )
        }
        Some(_) | None => (
            program.primary,
            TransitionPlan::compile(TransitionKind::Cut, 0, 1)
                .map_err(NativeSourceRenderError::InvalidMix)?,
        ),
    };
    Ok(NativeMixPlan {
        primary: program.primary,
        secondary,
        transition,
    })
}

pub(in crate::native_media) fn native_project_mix_plan(
    project: &NativeProjectPlan,
    program: ProgramFrame,
) -> Result<NativeProjectMixPlan, NativeSourceRenderError> {
    let Some(SwitcherTransitionKind::Stinger(slot)) = program.transition_kind else {
        return native_mix_plan(program).map(NativeProjectMixPlan::Transition);
    };
    let preview = program
        .secondary
        .filter(|preview| *preview != program.primary)
        .ok_or(NativeSourceRenderError::MissingTransitionKind)?;
    let config = project
        .stinger(slot)
        .ok_or(NativeSourceRenderError::MissingStingerConfiguration(slot))?;
    let frame = StingerFramePlan::compile(
        program.mix_numerator,
        program.mix_denominator,
        config.cut_point_frames,
    )
    .map_err(NativeSourceRenderError::InvalidStinger)?;
    Ok(NativeProjectMixPlan::Stinger(NativeStingerMixPlan {
        program: program.primary,
        preview,
        media: config.media_input,
        frame,
    }))
}

pub(in crate::native_media) fn native_fade_to_black_plan(
    frame: FadeToBlackFrame,
) -> Result<FadeToBlackPlan, NativeSourceRenderError> {
    let start = CompositorFadeToBlackPosition::compile(
        frame.interval_start().numerator(),
        frame.interval_start().denominator(),
    )
    .map_err(NativeSourceRenderError::InvalidFadeToBlack)?;
    let end = CompositorFadeToBlackPosition::compile(
        frame.interval_end().numerator(),
        frame.interval_end().denominator(),
    )
    .map_err(NativeSourceRenderError::InvalidFadeToBlack)?;
    Ok(FadeToBlackPlan::new(
        start,
        end,
        CompositorFadeToBlackPosition::BLACK,
    ))
}

/// Reusable private GPU target for blocking SDR Program capture.
///
/// The target is fixed-size `Rgba8Unorm`, and the transform explicitly writes
/// sRGB-encoded Rec.709 pixels from canonical `Rgba16Float` Program light. No
/// native texture or backend handle is exposed.
pub struct NativeProgramReadback {
    target: NativeTexture,
    transform: NativeSdrOutputTransform,
}

impl NativeProgramReadback {
    /// Returns the fixed output width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.target.width()
    }

    /// Returns the fixed output height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.target.height()
    }
}

impl NativeMediaRuntime {
    /// Renders the engine's authoritative frame from retained GPU source
    /// prefixes. Source frames are selected by rebased PTS at the exact output
    /// deadline, with the final retained frame held only after confirmed EOS.
    /// A frame without a secondary is rendered as
    /// `Cut(primary, primary)`; a frame with one is rendered using its supported
    /// transition kind and exact numerator and denominator, then applies the
    /// authoritative FTB interval endpoint. This method performs no decode,
    /// normalization, source upload, or CPU readback.
    ///
    /// # Errors
    ///
    /// Returns a typed missing-source, registry-dimension, invalid-mix, or
    /// native compositor failure.
    pub async fn render_frame_result(
        &self,
        registry: &NativeSourceRegistry,
        frame: &FrameResult,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let plan = native_mix_plan(frame.program)?;
        let fade_to_black = native_fade_to_black_plan(frame.fade_to_black)?;
        let primary = registry_frame(registry, plan.primary, frame.deadline)?;
        let secondary = registry_frame(registry, plan.secondary, frame.deadline)?;
        let program = self
            .renderer
            .render(
                &self.context,
                plan.transition,
                primary.texture(),
                secondary.texture(),
            )
            .await
            .map_err(NativeSourceRenderError::Compositor)?;
        self.fade_to_black_renderer
            .render(&self.context, fade_to_black, &program)
            .await
            .map_err(NativeSourceRenderError::FadeToBlack)
    }

    #[allow(clippy::too_many_lines)] // scene crops, sources, and release in one pass
    pub(in crate::native_media) async fn render_project_scenes(
        &self,
        registry: &NativeSourceRegistry,
        graded: &BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        execution: &mut NativeSceneExecution,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<BTreeMap<SceneId, (SourceId, NativeTexture)>, NativeSourceRenderError> {
        let mut outputs: BTreeMap<SceneId, (SourceId, NativeTexture)> = BTreeMap::new();
        for scene in &project.scenes {
            if !execution.required.contains(&scene.id) {
                continue;
            }
            let (composition, binding_sources) = project.frame_scene_draw(
                scene,
                frame,
                project.dimensions.width(),
                project.dimensions.height(),
                NativeSceneGrades {
                    layers: &project.grades.layers,
                    scene_inputs: &project.grades.scene_inputs,
                },
            );
            // Cropped aliases are composed once per source, then bound to
            // every layer token that reads them (IN-024).
            let mut cropped: BTreeMap<usize, NativeTexture> = BTreeMap::new();
            for (index, (_, source)) in binding_sources.iter().enumerate() {
                let NativeSceneSource::Alias {
                    input,
                    source: alias_source,
                    ..
                } = source
                else {
                    continue;
                };
                let Some(alias) = project.alias_crop(*input) else {
                    continue;
                };
                let target = match alias_source {
                    NativeAliasSource::Leaf(leaf) => graded
                        .get(leaf)
                        .map_or_else(
                            || {
                                registry_frame(registry, *leaf, frame.deadline)
                                    .map(NativeWorkingFrame::texture)
                            },
                            Ok,
                        )
                        .map_err(|_| NativeSourceRenderError::MissingSource { input: *input })?,
                    NativeAliasSource::Scene(dependency) => {
                        &outputs
                            .get(dependency)
                            .ok_or(NativeSourceRenderError::MissingSource { input: *input })?
                            .1
                    }
                    NativeAliasSource::Feed(feed) => {
                        if let Some(texture) = feeds.get(*feed) {
                            texture
                        } else {
                            let black = scene
                                .black_scene
                                .ok_or(NativeSourceRenderError::MissingSource { input: *input })?;
                            &outputs
                                .get(&black)
                                .ok_or(NativeSourceRenderError::MissingSource { input: *input })?
                                .1
                        }
                    }
                };
                let texture = self
                    .crop_project_texture(
                        project.dimensions,
                        alias.crop,
                        project.alias_layer(*input).effects.as_slice(),
                        alias.mask,
                        alias.opacity,
                        false,
                        target,
                    )
                    .await?;
                cropped.insert(index, texture);
            }
            let sources = binding_sources
                .iter()
                .enumerate()
                .map(|(index, (token, source))| {
                    let texture = if let Some(texture) = cropped.get(&index) {
                        texture
                    } else {
                        match source {
                            NativeSceneSource::Leaf(input) => {
                                leaf_texture(registry, graded, *input, frame.deadline)?
                            }
                            NativeSceneSource::Scene(dependency) => {
                                &outputs
                                    .get(dependency)
                                    .ok_or(NativeSourceRenderError::MissingSource {
                                        input: frame.program.primary,
                                    })?
                                    .1
                            }
                            NativeSceneSource::Feed { input, feed } => {
                                if let Some(texture) = graded.get(input) {
                                    texture
                                } else if let Some(texture) = feeds.get(*feed) {
                                    texture
                                } else {
                                    let black = scene.black_scene.ok_or(
                                        NativeSourceRenderError::MissingSource { input: *input },
                                    )?;
                                    &outputs
                                        .get(&black)
                                        .ok_or(NativeSourceRenderError::MissingSource {
                                            input: *input,
                                        })?
                                        .1
                                }
                            }
                            NativeSceneSource::Alias { .. } => {
                                return Err(NativeSourceRenderError::MissingSource {
                                    input: frame.program.primary,
                                });
                            }
                        }
                    };
                    Ok(NativeSourceFrame::new(*token, texture))
                })
                .collect::<Result<Vec<_>, NativeSourceRenderError>>()?;
            let output = self
                .composition_renderer
                .render(&self.context, &composition, &sources)
                .await
                .map_err(NativeSourceRenderError::SceneCompositor)?;
            drop(sources);
            outputs.insert(scene.id, (scene.output, output));
            let dependencies = execution
                .dependencies
                .get(&scene.id)
                .cloned()
                .unwrap_or_default();
            for dependency in dependencies {
                let consumers = execution
                    .remaining_consumers
                    .get_mut(&dependency)
                    .ok_or(NativeSourceRenderError::ResourceBounds)?;
                *consumers = consumers
                    .checked_sub(1)
                    .ok_or(NativeSourceRenderError::ResourceBounds)?;
                if *consumers == 0 && !execution.roots.contains(&dependency) {
                    outputs.remove(&dependency);
                }
            }
        }
        debug_assert!(outputs.keys().all(|scene| execution.roots.contains(scene)));
        Ok(outputs)
    }

    /// Derives the active scene roots from the authoritative transition, renders
    /// only their dependency closure once in dependency-first order, releases
    /// non-root outputs after their last consumer, then applies Cut, Fade, or
    /// Wipe followed by the authoritative FTB interval endpoint.
    ///
    /// # Errors
    ///
    /// Returns a typed missing source, scene-composition, or transition failure.
    pub async fn render_project_frame_result(
        &self,
        registry: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        self.render_project_frame_result_with_stingers(registry, registry, project, frame)
            .await
    }

    /// Renders one authoritative frame using an independent clip-local Stinger
    /// registry while normal Program and Preview sources remain on the show
    /// timeline.
    ///
    /// # Errors
    ///
    /// Returns a typed project route, source, scene, Stinger compositor, or
    /// transition failure.
    pub async fn render_project_frame_result_with_stingers(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        self.render_project_frame_result_with_stingers_and_feeds(
            registry,
            stingers,
            project,
            frame,
            NativeFeedFrames::default(),
        )
        .await
    }

    /// Renders one authoritative frame with the previous tick's committed
    /// Program and Preview pictures for mix-feed inputs (IN-025).
    ///
    /// # Errors
    ///
    /// Returns the same typed failures as
    /// [`Self::render_project_frame_result_with_stingers`].
    pub async fn render_project_frame_result_with_stingers_and_feeds(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let output = project.output_ids().first().copied();
        let mut rendered = self
            .render_project_output_set_with_stingers(
                registry,
                stingers,
                project,
                frame,
                &[output],
                feeds,
            )
            .await?;
        rendered
            .pop()
            .map(|(_, texture)| texture)
            .ok_or(NativeSourceRenderError::ResourceBounds)
    }

    /// Renders and retains one independent GPU texture for every configured
    /// project output. The Program transition or Stinger is shared, while each
    /// output receives only its included overlays before the common FTB state.
    /// Output order is exactly the stable project order.
    ///
    /// A project with no configured outputs returns an empty set; the singular
    /// Program render API remains available for that valid headless project.
    ///
    /// # Errors
    ///
    /// Returns a typed project route, source, scene, Stinger compositor,
    /// per-output composition, or transition failure.
    pub async fn render_project_outputs_with_stingers(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
    ) -> Result<Vec<NativeOutputFrame>, NativeSourceRenderError> {
        self.render_project_outputs_with_stingers_and_feeds(
            registry,
            stingers,
            project,
            frame,
            NativeFeedFrames::default(),
        )
        .await
    }

    /// Renders every configured output with the previous tick's committed
    /// Program and Preview pictures for mix-feed inputs (IN-025).
    ///
    /// # Errors
    ///
    /// Returns the same typed failures as
    /// [`Self::render_project_outputs_with_stingers`].
    pub async fn render_project_outputs_with_stingers_and_feeds(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<Vec<NativeOutputFrame>, NativeSourceRenderError> {
        let outputs = project
            .output_ids()
            .iter()
            .copied()
            .map(Some)
            .collect::<Vec<_>>();
        if outputs.is_empty() {
            return Ok(Vec::new());
        }
        self.render_project_output_set_with_stingers(
            registry, stingers, project, frame, &outputs, feeds,
        )
        .await?
        .into_iter()
        .map(|(output, texture)| {
            output
                .map(|output| NativeOutputFrame { output, texture })
                .ok_or(NativeSourceRenderError::ResourceBounds)
        })
        .collect()
    }

    /// Renders every configured project output together with the requested
    /// SW-011 display multiview views in one shared GPU pass.
    ///
    /// Each display view is planned with the same exact multiview geometry as
    /// the CPU reference, composed from the frame's project textures, and
    /// decorated by the native GPU overlay pass; a view that cannot be
    /// resolved yields no texture without failing the project outputs.
    ///
    /// # Errors
    ///
    /// Returns the same typed project-output failures as
    /// [`Self::render_project_outputs_with_stingers_and_feeds`].
    pub async fn render_project_outputs_with_stingers_and_feeds_and_multiviews(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        feeds: NativeFeedFrames<'_>,
        display_multiviews: &[Option<NativeDisplayMultiviewRequest>; 4],
    ) -> Result<NativeProjectRenderOutcome, NativeSourceRenderError> {
        if project.output_ids().is_empty() {
            let (mut outputs, multiviews) = self
                .render_project_output_set_with_multiviews(
                    registry,
                    stingers,
                    project,
                    frame,
                    &[None],
                    feeds,
                    Some(display_multiviews),
                )
                .await?;
            let (_, texture) = outputs
                .pop()
                .ok_or(NativeSourceRenderError::ResourceBounds)?;
            return Ok(NativeProjectRenderOutcome {
                unbound_program: Some(texture),
                outputs: Vec::new(),
                multiviews,
            });
        }
        let outputs = project
            .output_ids()
            .iter()
            .copied()
            .map(Some)
            .collect::<Vec<_>>();
        let (rendered, multiviews) = self
            .render_project_output_set_with_multiviews(
                registry,
                stingers,
                project,
                frame,
                &outputs,
                feeds,
                Some(display_multiviews),
            )
            .await?;
        let outputs = rendered
            .into_iter()
            .map(|(output, texture)| {
                output
                    .map(|output| NativeOutputFrame { output, texture })
                    .ok_or(NativeSourceRenderError::ResourceBounds)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(NativeProjectRenderOutcome {
            unbound_program: None,
            outputs,
            multiviews,
        })
    }

    pub(in crate::native_media) async fn render_project_output_set_with_stingers(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        outputs: &[Option<OutputId>],
        feeds: NativeFeedFrames<'_>,
    ) -> Result<Vec<(Option<OutputId>, NativeTexture)>, NativeSourceRenderError> {
        self.render_project_output_set_with_multiviews(
            registry, stingers, project, frame, outputs, feeds, None,
        )
        .await
        .map(|(outputs, _)| outputs)
    }

    #[allow(clippy::too_many_lines)] // one pass over the project outputs
    #[allow(clippy::too_many_arguments)] // project render paths, outputs, feeds, and multiviews
    pub(in crate::native_media) async fn render_project_output_set_with_multiviews(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        outputs: &[Option<OutputId>],
        feeds: NativeFeedFrames<'_>,
        display_multiviews: Option<&[Option<NativeDisplayMultiviewRequest>; 4]>,
    ) -> Result<
        (
            Vec<(Option<OutputId>, NativeTexture)>,
            [Option<NativeTexture>; 4],
        ),
        NativeSourceRenderError,
    > {
        if outputs.is_empty() {
            return Err(NativeSourceRenderError::ResourceBounds);
        }
        // An enabled logical output replaces Program with its own feed,
        // overlay policy, and audio map (SW-012); an output without routing
        // keeps the Program-only behavior.
        let plans = outputs
            .iter()
            .map(|output| output.and_then(|output| frame.logical_outputs.plan_for(output)))
            .collect::<Vec<_>>();
        let overlay_sets = outputs
            .iter()
            .zip(plans.iter().copied())
            .map(|(output, plan)| match plan {
                Some(plan) => plan.overlays.iter().filter_map(plan_overlay).collect(),
                None => output.map_or_else(Vec::new, |output| {
                    NativeProjectPlan::program_overlays(frame, output)
                }),
            })
            .collect::<Vec<_>>();
        let plan = native_project_mix_plan(project, frame.program)?;
        let program_inputs = match plan {
            NativeProjectMixPlan::Transition(plan) => {
                vec![plan.primary, plan.secondary, plan.primary]
            }
            NativeProjectMixPlan::Stinger(plan) => vec![plan.program, plan.preview, plan.media],
        };
        let program_leaf_inputs = match plan {
            NativeProjectMixPlan::Stinger(plan) => vec![plan.program, plan.preview],
            NativeProjectMixPlan::Transition(_) => program_inputs.clone(),
        };
        let mut extra_inputs = Vec::new();
        for slot in frame.logical_outputs.render_order.iter().copied() {
            let Some(Ok(plan)) = frame.logical_outputs.output(slot) else {
                continue;
            };
            match &plan.video {
                OutputVideo::Background(background) => {
                    if !is_program_background(background, frame.program)
                        && let Some(input) = settled_input(background)
                    {
                        extra_inputs.push(input);
                    }
                }
                OutputVideo::MultiView(cells) => {
                    for cell in cells {
                        if let CellFeed::Background(background) = cell.feed
                            && !is_program_background(&background, frame.program)
                            && let Some(input) = settled_input(&background)
                        {
                            extra_inputs.push(input);
                        }
                    }
                }
            }
            extra_inputs.extend(plan.overlays.iter().filter_map(|layer| match layer.source {
                fm_switcher::MixLayer::Input(input) => Some(input),
                fm_switcher::MixLayer::Mix { .. } | fm_switcher::MixLayer::Black => None,
            }));
        }
        extra_inputs.extend(overlay_sets.iter().flatten().filter_map(
            |overlay| match overlay.source {
                NativeOverlaySource::Input(input) => Some(input),
                NativeOverlaySource::Mix(_) => None,
            },
        ));
        if let Some(requests) = display_multiviews {
            for request in requests.iter().flatten() {
                collect_display_multiview_inputs(request, project, frame, &mut extra_inputs);
            }
        }
        let mut inputs = program_inputs;
        inputs.extend(extra_inputs.iter().copied());
        inputs.sort_unstable();
        inputs.dedup();
        let mut leaf_inputs = program_leaf_inputs;
        leaf_inputs.extend(extra_inputs);
        leaf_inputs.sort_unstable();
        leaf_inputs.dedup();
        let mut execution = project
            .scene_execution_for_frame(&inputs, frame)
            .ok_or(NativeSourceRenderError::ResourceBounds)?;
        let _frame_slot = self.begin_project_frame()?;
        let mut graded = self
            .grade_project_leaves(registry, project, &leaf_inputs, &execution, frame.deadline)
            .await?;
        self.grade_feed_inputs(project, &leaf_inputs, &execution, feeds, &mut graded)
            .await?;
        self.render_alias_leaf_crops(
            registry,
            project,
            &leaf_inputs,
            frame.deadline,
            feeds,
            &mut graded,
        )
        .await?;
        let (program, scene_outputs) = self
            .render_project_base_with_stingers(
                registry,
                &mut graded,
                &inputs,
                stingers,
                project,
                frame,
                plan,
                &mut execution,
                feeds,
            )
            .await?;
        // Render every logical output in dependency order so a MultiView can
        // read another output's finished texture, then render outputs that
        // keep the legacy Program-only behavior.
        let mut logical_outputs: BTreeMap<OutputId, NativeTexture> = BTreeMap::new();
        for slot in frame.logical_outputs.render_order.iter().copied() {
            let Some(Ok(plan)) = frame.logical_outputs.output(slot) else {
                continue;
            };
            let texture = self
                .render_logical_output(
                    registry,
                    &graded,
                    project,
                    &scene_outputs,
                    frame,
                    plan,
                    &program,
                    &logical_outputs,
                    feeds,
                )
                .await?;
            logical_outputs.insert(plan.output, texture);
        }
        let mut rendered = Vec::with_capacity(outputs.len());
        for (index, output) in outputs.iter().enumerate() {
            let texture = if let Some(plan) = plans[index] {
                logical_outputs.remove(&plan.output).ok_or(
                    NativeSourceRenderError::MissingOutputTexture {
                        output: plan.output,
                    },
                )?
            } else {
                // An output without logical routing keeps showing Program.
                let overlays = output.map_or_else(Vec::new, |output| {
                    NativeProjectPlan::program_overlays(frame, output)
                });
                self.finish_project_output(
                    registry,
                    &graded,
                    project,
                    &scene_outputs,
                    frame,
                    output.map_or(frame.fade_to_black, |output| {
                        frame.fade_to_black_for(output)
                    }),
                    &program,
                    &overlays,
                    feeds,
                )
                .await?
            };
            rendered.push((*output, texture));
        }
        let multiviews = match display_multiviews {
            Some(requests) => {
                self.render_display_multiviews(
                    registry,
                    &graded,
                    project,
                    &scene_outputs,
                    frame,
                    feeds,
                    &rendered,
                    requests,
                )
                .await
            }
            None => std::array::from_fn(|_| None),
        };
        self.finish_project_frame()?;
        Ok((rendered, multiviews))
    }

    #[allow(clippy::too_many_arguments)] // project render context, outputs, and multiview requests
    pub(in crate::native_media) async fn render_display_multiviews<'a>(
        &'a self,
        registry: &'a NativeSourceRegistry,
        graded: &'a BTreeMap<InputId, NativeTexture>,
        project: &'a NativeProjectPlan,
        scene_outputs: &'a BTreeMap<SceneId, (SourceId, NativeTexture)>,
        frame: &'a FrameResult,
        feeds: NativeFeedFrames<'a>,
        rendered: &'a [(Option<OutputId>, NativeTexture)],
        requests: &'a [Option<NativeDisplayMultiviewRequest>; 4],
    ) -> [Option<NativeTexture>; 4] {
        let mut textures: [Option<NativeTexture>; 4] = std::array::from_fn(|_| None);
        for (index, request) in requests.iter().enumerate() {
            let Some(request) = request else {
                continue;
            };
            if let Ok(texture) = self
                .render_display_multiview(
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    frame,
                    feeds,
                    rendered,
                    request,
                )
                .await
            {
                textures[index] = Some(texture);
            }
        }
        textures
    }

    #[allow(clippy::too_many_arguments)] // project render context, outputs, and one view
    #[allow(clippy::too_many_lines)] // compose one view and run its overlay pass
    pub(in crate::native_media) async fn render_display_multiview<'a>(
        &'a self,
        registry: &'a NativeSourceRegistry,
        graded: &'a BTreeMap<InputId, NativeTexture>,
        project: &'a NativeProjectPlan,
        scene_outputs: &'a BTreeMap<SceneId, (SourceId, NativeTexture)>,
        frame: &'a FrameResult,
        feeds: NativeFeedFrames<'a>,
        rendered: &'a [(Option<OutputId>, NativeTexture)],
        request: &NativeDisplayMultiviewRequest,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let dimensions = project.dimensions();
        let width = dimensions.width();
        let height = dimensions.height();
        let plan = plan_multiview_view(&request.definition, request.view, width, height)
            .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let program_texture = rendered
            .first()
            .map(|(_, texture)| texture)
            .ok_or(NativeSourceRenderError::ResourceBounds)?;
        let mut textures: Vec<(MultiviewSource, MultiviewCellTexture<'a>)> =
            Vec::with_capacity(plan.cells().len());
        for cell in plan.cells() {
            let texture = match cell.source {
                MultiviewSource::Program => MultiviewCellTexture::Borrowed(program_texture),
                MultiviewSource::Preview => MultiviewCellTexture::Borrowed(project_texture(
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    feeds,
                    request.preview,
                    frame.deadline,
                )?),
                MultiviewSource::Input(input) => MultiviewCellTexture::Borrowed(project_texture(
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    feeds,
                    input,
                    frame.deadline,
                )?),
                MultiviewSource::Mix(mix) => {
                    self.multiview_mix_texture(
                        registry,
                        graded,
                        project,
                        scene_outputs,
                        frame,
                        feeds,
                        program_texture,
                        mix,
                    )
                    .await?
                }
            };
            textures.push((cell.source, texture));
        }
        let scene = compile_multiview_scene_fitted(
            &plan,
            width,
            height,
            CompositorRgba8::new(0, 0, 0, u8::MAX),
            0,
            FitPolicy::Fit,
            |source| {
                let (index, (_, texture)) = textures
                    .iter()
                    .enumerate()
                    .find(|(_, (known, _))| *known == source)?;
                let id = u64::try_from(index + 1).ok().map(SourceId::new)?;
                Some(MultiviewSourceFrame::new(
                    id,
                    texture.as_ref().width(),
                    texture.as_ref().height(),
                ))
            },
        )
        .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let (composition, _) = compile_scene(&scene, OutputTarget::Program)
            .map_err(NativeSourceRenderError::InvalidOutputComposition)?;
        let native_sources = textures
            .iter()
            .enumerate()
            .map(|(index, (_, texture))| {
                let id = u64::try_from(index + 1)
                    .map(SourceId::new)
                    .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
                Ok(NativeSourceFrame::new(id, texture.as_ref()))
            })
            .collect::<Result<Vec<_>, NativeSourceRenderError>>()?;
        let composed = self
            .composition_renderer
            .render(&self.context, &composition, &native_sources)
            .await
            .map_err(NativeSourceRenderError::SceneCompositor)?;
        drop(native_sources);
        let overlays = request.definition.overlays;
        if !overlays.labels && !overlays.tally && !overlays.clocks && !overlays.meters {
            return Ok(composed);
        }
        let cells = plan
            .cells()
            .iter()
            .map(|cell| GridCell {
                row: cell.row,
                column: cell.column,
                x: cell.x,
                y: cell.y,
                width: cell.width,
                height: cell.height,
            })
            .collect::<Vec<_>>();
        let sources = plan
            .cells()
            .iter()
            .map(|cell| cell.source)
            .collect::<Vec<_>>();
        self.multiview_overlays
            .render(
                &self.context,
                &composed,
                &cells,
                &sources,
                overlays,
                &request.definition.audio_meters,
                &request.overlays,
            )
            .await
            .map_err(NativeSourceRenderError::SceneCompositor)
    }

    #[allow(clippy::too_many_arguments)] // project render context, outputs, and one mix
    pub(in crate::native_media) async fn multiview_mix_texture<'a>(
        &'a self,
        registry: &'a NativeSourceRegistry,
        graded: &'a BTreeMap<InputId, NativeTexture>,
        project: &'a NativeProjectPlan,
        scene_outputs: &'a BTreeMap<SceneId, (SourceId, NativeTexture)>,
        frame: &'a FrameResult,
        feeds: NativeFeedFrames<'a>,
        program_texture: &'a NativeTexture,
        mix: u8,
    ) -> Result<MultiviewCellTexture<'a>, NativeSourceRenderError> {
        if mix == fm_model::MAIN_MIX_NUMBER {
            return Ok(MultiviewCellTexture::Borrowed(program_texture));
        }
        let mut current =
            fm_switcher::MixId::new(mix).ok_or(NativeSourceRenderError::ResourceBounds)?;
        let mut seen = Vec::new();
        loop {
            if seen.contains(&current) || seen.len() > MAX_SECONDARY_MIXES {
                return Err(NativeSourceRenderError::ResourceBounds);
            }
            let mix_frame = frame
                .secondary_mixes
                .mix(current)
                .ok_or(NativeSourceRenderError::ResourceBounds)?;
            match mix_frame.primary {
                MixLayer::Input(input) => {
                    return Ok(MultiviewCellTexture::Borrowed(project_texture(
                        registry,
                        graded,
                        project,
                        scene_outputs,
                        feeds,
                        input,
                        frame.deadline,
                    )?));
                }
                MixLayer::Mix { mix: next, .. } => {
                    seen.push(current);
                    current = next;
                }
                MixLayer::Black => {
                    let black = FadeToBlackPlan::new(
                        CompositorFadeToBlackPosition::BLACK,
                        CompositorFadeToBlackPosition::BLACK,
                        CompositorFadeToBlackPosition::BLACK,
                    );
                    let texture = self
                        .fade_to_black_renderer
                        .render(&self.context, black, program_texture)
                        .await
                        .map_err(NativeSourceRenderError::FadeToBlack)?;
                    return Ok(MultiviewCellTexture::Owned(texture));
                }
            }
        }
    }

    /// Renders one enabled logical output's plan (SW-012): its background or
    /// `MultiView`, its overlay layers, the program grade, and Fade to Black.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native_media) async fn render_logical_output(
        &self,
        registry: &NativeSourceRegistry,
        graded: &BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        scene_outputs: &BTreeMap<SceneId, (SourceId, NativeTexture)>,
        frame: &FrameResult,
        plan: &OutputRenderPlan,
        program: &NativeTexture,
        logical_outputs: &BTreeMap<OutputId, NativeTexture>,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let overlays = plan
            .overlays
            .iter()
            .filter_map(plan_overlay)
            .collect::<Vec<_>>();
        match &plan.video {
            OutputVideo::MultiView(cells) => {
                let base = self
                    .compose_output_multiview(
                        registry,
                        graded,
                        project,
                        scene_outputs,
                        frame,
                        program,
                        logical_outputs,
                        cells,
                        feeds,
                    )
                    .await?;
                self.finish_project_output(
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    frame,
                    logical_output_fade_to_black(plan, frame),
                    &base,
                    &overlays,
                    feeds,
                )
                .await
            }
            OutputVideo::Background(background) => {
                let base = if is_program_background(background, frame.program) {
                    LogicalBase::Borrowed(program)
                } else if let Some(input) = settled_input(background) {
                    LogicalBase::Borrowed(project_texture(
                        registry,
                        graded,
                        project,
                        scene_outputs,
                        feeds,
                        input,
                        frame.deadline,
                    )?)
                } else {
                    LogicalBase::Owned(
                        self.render_background_texture(
                            registry,
                            graded,
                            project,
                            scene_outputs,
                            frame,
                            background,
                            program,
                            feeds,
                        )
                        .await?,
                    )
                };
                self.finish_project_output(
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    frame,
                    logical_output_fade_to_black(plan, frame),
                    base.as_ref(),
                    &overlays,
                    feeds,
                )
                .await
            }
        }
    }

    /// Composes one logical output's `MultiView` grid (SW-012), reading Program,
    /// settled inputs, and already-rendered logical outputs.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native_media) async fn compose_output_multiview<'a>(
        &'a self,
        registry: &'a NativeSourceRegistry,
        graded: &'a BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        scene_outputs: &'a BTreeMap<SceneId, (SourceId, NativeTexture)>,
        frame: &FrameResult,
        program: &'a NativeTexture,
        logical_outputs: &'a BTreeMap<OutputId, NativeTexture>,
        cells: &[fm_switcher::MultiViewCellPlan],
        feeds: NativeFeedFrames<'a>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let layout = GridLayout::for_cells(cells.len())
            .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let grid = plan_grid(
            project.dimensions.width(),
            project.dimensions.height(),
            layout,
            cells.len(),
        )
        .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let mut textures = Vec::with_capacity(cells.len());
        for (index, cell) in cells.iter().enumerate() {
            textures.push(
                self.logical_cell_texture(
                    index,
                    cell.feed,
                    frame,
                    program,
                    logical_outputs,
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    feeds,
                )
                .await?,
            );
        }
        let mut unique: Vec<(LogicalCellFeed, &NativeTexture)> = Vec::new();
        for (feed, texture) in &textures {
            if !unique.iter().any(|(known, _)| known == feed) {
                unique.push((*feed, texture.as_ref()));
            }
        }
        let scene = compile_grid_scene_fitted(
            &grid,
            project.dimensions.width(),
            project.dimensions.height(),
            CompositorRgba8::new(0, 0, 0, u8::MAX),
            0,
            FitPolicy::Fit,
            |index, _cell| {
                let (feed, texture) = &textures[index];
                let source = unique
                    .iter()
                    .position(|(known, _)| known == feed)
                    .and_then(|position| u64::try_from(position + 1).ok())
                    .map(SourceId::new)?;
                Some(MultiviewSourceFrame::new(
                    source,
                    texture.as_ref().width(),
                    texture.as_ref().height(),
                ))
            },
        )
        .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let (composition, _) = compile_scene(&scene, OutputTarget::Program)
            .map_err(NativeSourceRenderError::InvalidOutputComposition)?;
        let sources = unique
            .iter()
            .enumerate()
            .map(|(index, (_, texture))| {
                let source = u64::try_from(index + 1)
                    .map(SourceId::new)
                    .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
                Ok(NativeSourceFrame::new(source, texture))
            })
            .collect::<Result<Vec<_>, NativeSourceRenderError>>()?;
        let composed = self
            .composition_renderer
            .render(&self.context, &composition, &sources)
            .await
            .map_err(NativeSourceRenderError::SceneCompositor)?;
        drop(sources);
        Ok(composed)
    }

    /// Resolves one logical-output `MultiView` cell to its texture and feed
    /// identity (SW-012). Referenced logical outputs were rendered earlier in
    /// [`OutputRoutingFrame::render_order`](fm_switcher::OutputRoutingFrame).
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native_media) async fn logical_cell_texture<'a>(
        &self,
        index: usize,
        feed: CellFeed,
        frame: &FrameResult,
        program: &'a NativeTexture,
        logical_outputs: &'a BTreeMap<OutputId, NativeTexture>,
        registry: &'a NativeSourceRegistry,
        graded: &'a BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        scene_outputs: &'a BTreeMap<SceneId, (SourceId, NativeTexture)>,
        feeds: NativeFeedFrames<'a>,
    ) -> Result<(LogicalCellFeed, LogicalCellTexture<'a>), NativeSourceRenderError> {
        match feed {
            CellFeed::Background(background) => {
                if is_program_background(&background, frame.program) {
                    Ok((
                        LogicalCellFeed::Program,
                        LogicalCellTexture::Borrowed(program),
                    ))
                } else if let Some(input) = settled_input(&background) {
                    Ok((
                        LogicalCellFeed::Input(input),
                        LogicalCellTexture::Borrowed(project_texture(
                            registry,
                            graded,
                            project,
                            scene_outputs,
                            feeds,
                            input,
                            frame.deadline,
                        )?),
                    ))
                } else {
                    let feed = match background.primary {
                        FeedLayer::Mix { mix, .. }
                            if background.secondary.is_none()
                                && background.transition_kind.is_none() =>
                        {
                            LogicalCellFeed::Mix(mix)
                        }
                        _ => LogicalCellFeed::Composite(index),
                    };
                    Ok((
                        feed,
                        LogicalCellTexture::Owned(
                            self.render_background_texture(
                                registry,
                                graded,
                                project,
                                scene_outputs,
                                frame,
                                &background,
                                program,
                                feeds,
                            )
                            .await?,
                        ),
                    ))
                }
            }
            CellFeed::Output(slot) => {
                let Some(Ok(plan)) = frame.logical_outputs.output(slot) else {
                    return Err(NativeSourceRenderError::ResourceBounds);
                };
                let texture = logical_outputs.get(&plan.output).ok_or(
                    NativeSourceRenderError::MissingOutputTexture {
                        output: plan.output,
                    },
                )?;
                Ok((
                    LogicalCellFeed::Output(plan.output),
                    LogicalCellTexture::Borrowed(texture),
                ))
            }
        }
    }

    /// Applies one output's overlay layers, the program grade, and its
    /// Fade-to-Black state to `base`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native_media) async fn finish_project_output(
        &self,
        registry: &NativeSourceRegistry,
        graded: &BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        scene_outputs: &BTreeMap<SceneId, (SourceId, NativeTexture)>,
        frame: &FrameResult,
        fade_to_black: FadeToBlackFrame,
        base: &NativeTexture,
        overlays: &[NativeProgramOverlay],
        feeds: NativeFeedFrames<'_>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let composed = self
            .render_project_overlays(
                registry,
                graded,
                project,
                scene_outputs,
                frame.deadline,
                base,
                overlays,
                feeds,
                None,
            )
            .await?;
        // The program grade colours each composed output before FTB.
        let composed = match &project.grades.program {
            Some(lut) => self
                .grade_renderer
                .apply(&self.context, lut, &composed)
                .await
                .map_err(NativeSourceRenderError::Grade)?,
            None => composed,
        };
        // Fade to Black fades only the outputs it affects (SW-004).
        let fade_to_black = native_fade_to_black_plan(fade_to_black)?;
        self.fade_to_black_renderer
            .render(&self.context, fade_to_black, &composed)
            .await
            .map_err(NativeSourceRenderError::FadeToBlack)
    }

    /// Composes one logical-output background (SW-012, IN-023): a single
    /// input, black, or a secondary mix, with its running transition.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native_media) async fn render_background_texture(
        &self,
        registry: &NativeSourceRegistry,
        graded: &BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        scene_outputs: &BTreeMap<SceneId, (SourceId, NativeTexture)>,
        frame: &FrameResult,
        background: &BackgroundPlan,
        program: &NativeTexture,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let mut seen = Vec::new();
        let primary = self
            .feed_texture(
                registry,
                graded,
                project,
                scene_outputs,
                frame,
                program,
                background.primary,
                &mut seen,
                feeds,
            )
            .await?;
        let (Some(secondary), Some(kind)) = (background.secondary, background.transition_kind)
        else {
            return Ok(primary);
        };
        let secondary = self
            .feed_texture(
                registry,
                graded,
                project,
                scene_outputs,
                frame,
                program,
                secondary,
                &mut seen,
                feeds,
            )
            .await?;
        let kind = compositor_transition_kind(kind)
            .ok_or(NativeSourceRenderError::UnsupportedTransition(kind))?;
        let plan =
            TransitionPlan::compile(kind, background.mix_numerator, background.mix_denominator)
                .map_err(NativeSourceRenderError::InvalidMix)?;
        self.renderer
            .render(&self.context, plan, &primary, &secondary)
            .await
            .map_err(NativeSourceRenderError::Compositor)
    }

    /// Resolves one logical-output feed to an owned texture.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native_media) async fn feed_texture(
        &self,
        registry: &NativeSourceRegistry,
        graded: &BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        scene_outputs: &BTreeMap<SceneId, (SourceId, NativeTexture)>,
        frame: &FrameResult,
        program: &NativeTexture,
        feed: FeedLayer,
        seen: &mut Vec<MixId>,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        match feed {
            FeedLayer::Input(input) => {
                let texture = project_texture(
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    feeds,
                    input,
                    frame.deadline,
                )?;
                self.copy_project_texture(
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    frame.deadline,
                    texture,
                    feeds,
                )
                .await
            }
            FeedLayer::Black => {
                let black = FadeToBlackPlan::new(
                    CompositorFadeToBlackPosition::BLACK,
                    CompositorFadeToBlackPosition::BLACK,
                    CompositorFadeToBlackPosition::BLACK,
                );
                self.fade_to_black_renderer
                    .render(&self.context, black, program)
                    .await
                    .map_err(NativeSourceRenderError::FadeToBlack)
            }
            FeedLayer::Mix { mix, .. } => {
                Box::pin(self.render_mix_texture(
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    frame,
                    program,
                    mix,
                    seen,
                    feeds,
                ))
                .await
            }
        }
    }

    /// Composes a secondary mix's Program background and overlays (IN-023).
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_lines)] // background, transition, and mix overlays
    pub(in crate::native_media) async fn render_mix_texture(
        &self,
        registry: &NativeSourceRegistry,
        graded: &BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        scene_outputs: &BTreeMap<SceneId, (SourceId, NativeTexture)>,
        frame: &FrameResult,
        program: &NativeTexture,
        mix: MixId,
        seen: &mut Vec<MixId>,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        if mix.is_main() {
            return self
                .copy_project_texture(
                    registry,
                    graded,
                    project,
                    scene_outputs,
                    frame.deadline,
                    program,
                    feeds,
                )
                .await;
        }
        if seen.contains(&mix) {
            return Err(NativeSourceRenderError::SecondaryMixCycle(mix));
        }
        let mix_frame = frame
            .secondary_mixes
            .mix(mix)
            .ok_or(NativeSourceRenderError::MissingSecondaryMix(mix))?;
        seen.push(mix);
        let primary = self
            .feed_texture(
                registry,
                graded,
                project,
                scene_outputs,
                frame,
                program,
                mix_feed_layer(mix_frame.primary),
                seen,
                feeds,
            )
            .await?;
        let base = match (mix_frame.secondary, mix_frame.transition_kind) {
            (Some(secondary), Some(kind)) => {
                let secondary = self
                    .feed_texture(
                        registry,
                        graded,
                        project,
                        scene_outputs,
                        frame,
                        program,
                        mix_feed_layer(secondary),
                        seen,
                        feeds,
                    )
                    .await?;
                let kind = compositor_transition_kind(kind)
                    .ok_or(NativeSourceRenderError::UnsupportedTransition(kind))?;
                let plan = TransitionPlan::compile(
                    kind,
                    mix_frame.mix_numerator,
                    mix_frame.mix_denominator,
                )
                .map_err(NativeSourceRenderError::InvalidMix)?;
                self.renderer
                    .render(&self.context, plan, &primary, &secondary)
                    .await
                    .map_err(NativeSourceRenderError::Compositor)?
            }
            _ => primary,
        };
        let overlays = mix_frame
            .overlays
            .iter()
            .flatten()
            .filter_map(|overlay| {
                let source = match overlay.source {
                    fm_switcher::MixLayer::Input(input) => NativeOverlaySource::Input(input),
                    fm_switcher::MixLayer::Mix { mix, .. } => NativeOverlaySource::Mix(mix),
                    fm_switcher::MixLayer::Black => return None,
                };
                Some(NativeProgramOverlay {
                    source,
                    opacity: overlay.opacity,
                    position: OverlayPositionPreset::FullFrame,
                    border: OverlayBorderPreset::None,
                    motion: None,
                })
            })
            .collect::<Vec<_>>();
        let composed = self
            .render_project_overlays(
                registry,
                graded,
                project,
                scene_outputs,
                frame.deadline,
                &base,
                &overlays,
                feeds,
                Some((frame, &mut *seen)),
            )
            .await?;
        let composed = self
            .fade_to_black_renderer
            .render(
                &self.context,
                native_fade_to_black_plan(mix_frame.fade_to_black)?,
                &composed,
            )
            .await
            .map_err(NativeSourceRenderError::FadeToBlack)?;
        seen.pop();
        Ok(composed)
    }

    /// Copies `texture` into a new working texture with no overlays.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native_media) async fn copy_project_texture(
        &self,
        registry: &NativeSourceRegistry,
        graded: &BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        scene_outputs: &BTreeMap<SceneId, (SourceId, NativeTexture)>,
        deadline: ClockTime,
        texture: &NativeTexture,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        self.render_project_overlays(
            registry,
            graded,
            project,
            scene_outputs,
            deadline,
            texture,
            &[],
            feeds,
            None,
        )
        .await
    }

    /// Renders the frame's scenes, grades each Scene input among `inputs`
    /// that carries a grade over its composed scene (into `graded`, keyed by
    /// the Scene input), and mixes Program.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native_media) async fn render_project_base_with_stingers(
        &self,
        registry: &NativeSourceRegistry,
        graded: &mut BTreeMap<InputId, NativeTexture>,
        inputs: &[InputId],
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        plan: NativeProjectMixPlan,
        execution: &mut NativeSceneExecution,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<
        (NativeTexture, BTreeMap<SceneId, (SourceId, NativeTexture)>),
        NativeSourceRenderError,
    > {
        let scene_outputs = self
            .render_project_scenes(registry, graded, project, frame, execution, feeds)
            .await?;
        self.grade_scene_inputs(project, inputs, &scene_outputs, graded)
            .await?;
        self.render_alias_scene_crops(project, inputs, &scene_outputs, graded)
            .await?;
        let graded = &*graded;
        let program = match plan {
            NativeProjectMixPlan::Transition(plan) => {
                let primary = project_texture(
                    registry,
                    graded,
                    project,
                    &scene_outputs,
                    feeds,
                    plan.primary,
                    frame.deadline,
                )?;
                let secondary = project_texture(
                    registry,
                    graded,
                    project,
                    &scene_outputs,
                    feeds,
                    plan.secondary,
                    frame.deadline,
                )?;
                self.renderer
                    .render(&self.context, plan.transition, primary, secondary)
                    .await
                    .map_err(NativeSourceRenderError::Compositor)?
            }
            NativeProjectMixPlan::Stinger(plan) => {
                let program = project_texture(
                    registry,
                    graded,
                    project,
                    &scene_outputs,
                    feeds,
                    plan.program,
                    frame.deadline,
                )?;
                let preview = project_texture(
                    registry,
                    graded,
                    project,
                    &scene_outputs,
                    feeds,
                    plan.preview,
                    frame.deadline,
                )?;
                let (media_input, media) = match project.video_route(plan.media) {
                    Some(NativeVideoRoute::Leaf(input)) => (
                        input,
                        registry_stinger_frame(
                            stingers,
                            input,
                            project.frame_rate,
                            plan.frame.frame_index(),
                        )?
                        .texture(),
                    ),
                    Some(NativeVideoRoute::Scene(_)) | None => {
                        return Err(NativeSourceRenderError::StingerSourceNotPreloaded {
                            input: plan.media,
                        });
                    }
                };
                // Stinger media carries its media input's grade, like the
                // input anywhere else; the clip's alpha is unchanged.
                let graded_media = match project.grades.inputs.get(&media_input) {
                    Some(lut) => Some(
                        self.grade_renderer
                            .apply(&self.context, lut, media)
                            .await
                            .map_err(NativeSourceRenderError::Grade)?,
                    ),
                    None => None,
                };
                let media = graded_media.as_ref().unwrap_or(media);
                self.stinger_renderer
                    .render(&self.context, plan.frame, program, preview, media)
                    .await
                    .map_err(NativeSourceRenderError::Stinger)?
            }
        };
        Ok((program, scene_outputs))
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_lines)] // input and mix overlay resolution and composition
    pub(in crate::native_media) async fn render_project_overlays(
        &self,
        registry: &NativeSourceRegistry,
        graded: &BTreeMap<InputId, NativeTexture>,
        project: &NativeProjectPlan,
        scene_outputs: &BTreeMap<SceneId, (SourceId, NativeTexture)>,
        deadline: ClockTime,
        program: &NativeTexture,
        overlays: &[NativeProgramOverlay],
        feeds: NativeFeedFrames<'_>,
        mut mix_context: Option<(&FrameResult, &mut Vec<MixId>)>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let mut scene = CompositorScene::new(
            project.dimensions.width(),
            project.dimensions.height(),
            CompositorRgba8::new(0, 0, 0, u8::MAX),
        )
        .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let full_frame = Transform::new(
            0,
            0,
            project.dimensions.width(),
            project.dimensions.height(),
            CompositorRotation::Deg0,
        );
        scene.push_layer(SourceLayer::new(SourceId::new(0), 0, full_frame));
        for (index, overlay) in overlays.iter().enumerate() {
            let source = SourceId::new(
                u64::try_from(index + 1).map_err(|_| NativeSourceRenderError::ResourceBounds)?,
            );
            let z =
                i32::try_from(index + 1).map_err(|_| NativeSourceRenderError::ResourceBounds)?;
            // A moving overlay arrives pre-composed at full frame.
            if overlay.motion.is_some() {
                scene.push_layer(SourceLayer::new(source, z, full_frame));
                continue;
            }
            let transform = overlay_transform(project.dimensions, overlay.position)
                .ok_or(NativeSourceRenderError::ResourceBounds)?;
            let border_width = overlay_border_width(overlay.border, transform);
            scene.push_layer(
                SourceLayer::new(source, z, transform)
                    .with_opacity(overlay.opacity)
                    .with_inset_border(border_width),
            );
        }
        let (composition, _) = compile_scene(&scene, OutputTarget::Program)
            .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        // Mix overlays and moving overlays own their textures; input overlays
        // borrow one. Every texture outlives the composition that samples it.
        let mut owned: Vec<Option<NativeTexture>> = (0..overlays.len()).map(|_| None).collect();
        for (index, overlay) in overlays.iter().enumerate() {
            match overlay.source {
                NativeOverlaySource::Input(input) => {
                    let texture = project_texture(
                        registry,
                        graded,
                        project,
                        scene_outputs,
                        feeds,
                        input,
                        deadline,
                    )?;
                    if let Some(motion) = overlay.motion {
                        owned[index] = Some(
                            self.render_overlay_motion(project, overlay, motion, texture)
                                .await?,
                        );
                    }
                }
                NativeOverlaySource::Mix(mix) => {
                    let Some((frame, seen)) = mix_context.as_mut() else {
                        return Err(NativeSourceRenderError::MissingSecondaryMix(mix));
                    };
                    let texture = Box::pin(self.render_mix_texture(
                        registry,
                        graded,
                        project,
                        scene_outputs,
                        frame,
                        program,
                        mix,
                        seen,
                        feeds,
                    ))
                    .await?;
                    owned[index] = Some(match overlay.motion {
                        Some(motion) => {
                            self.render_overlay_motion(project, overlay, motion, &texture)
                                .await?
                        }
                        None => texture,
                    });
                }
            }
        }
        let mut sources = Vec::with_capacity(overlays.len() + 1);
        sources.push(NativeSourceFrame::new(SourceId::new(0), program));
        for (index, overlay) in overlays.iter().enumerate() {
            let source = SourceId::new(
                u64::try_from(index + 1).map_err(|_| NativeSourceRenderError::ResourceBounds)?,
            );
            let texture = match &owned[index] {
                Some(texture) => texture,
                None => match overlay.source {
                    NativeOverlaySource::Input(input) => project_texture(
                        registry,
                        graded,
                        project,
                        scene_outputs,
                        feeds,
                        input,
                        deadline,
                    )?,
                    NativeOverlaySource::Mix(mix) => {
                        return Err(NativeSourceRenderError::MissingSecondaryMix(mix));
                    }
                },
            };
            sources.push(NativeSourceFrame::new(source, texture));
        }
        self.composition_renderer
            .render(&self.context, &composition, &sources)
            .await
            .map_err(NativeSourceRenderError::SceneCompositor)
    }

    /// One overlay layer moved by its motion transition (SW-005): the layer
    /// is placed alone over transparency at its position and border, and
    /// the compositor transition runs from transparency to it (entering) or
    /// from it to transparency (leaving) at the motion's exact progress.
    pub(in crate::native_media) async fn render_overlay_motion(
        &self,
        project: &NativeProjectPlan,
        overlay: &NativeProgramOverlay,
        motion: fm_switcher::OverlayMotion,
        texture: &NativeTexture,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let kind =
            overlay_motion_kind(motion.kind).ok_or(NativeSourceRenderError::ResourceBounds)?;
        let transform = overlay_transform(project.dimensions, overlay.position)
            .ok_or(NativeSourceRenderError::ResourceBounds)?;
        let border_width = overlay_border_width(overlay.border, transform);
        let isolated = |opacity| -> Result<CompositionPlan, NativeSourceRenderError> {
            let mut scene = CompositorScene::new(
                project.dimensions.width(),
                project.dimensions.height(),
                CompositorRgba8::new(0, 0, 0, 0),
            )
            .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
            scene.push_layer(
                SourceLayer::new(SourceId::new(1), 0, transform)
                    .with_opacity(opacity)
                    .with_inset_border(border_width),
            );
            compile_scene(&scene, OutputTarget::Program)
                .map(|(composition, _)| composition)
                .map_err(|_| NativeSourceRenderError::ResourceBounds)
        };
        let layer_source = [NativeSourceFrame::new(SourceId::new(1), texture)];
        let layer = self
            .composition_renderer
            .render(&self.context, &isolated(u8::MAX)?, &layer_source)
            .await
            .map_err(NativeSourceRenderError::SceneCompositor)?;
        let transparent = self
            .composition_renderer
            .render(&self.context, &isolated(0)?, &layer_source)
            .await
            .map_err(NativeSourceRenderError::SceneCompositor)?;
        let plan = TransitionPlan::compile(kind, motion.numerator, motion.denominator)
            .map_err(NativeSourceRenderError::InvalidMix)?;
        let (from, to) = if motion.entering {
            (&transparent, &layer)
        } else {
            (&layer, &transparent)
        };
        self.renderer
            .render(&self.context, plan, from, to)
            .await
            .map_err(NativeSourceRenderError::Compositor)
    }

    /// Synchronous daemon wrapper for one authoritative program render.
    ///
    /// # Errors
    ///
    /// Returns a typed, path-free source-registry or compositor failure.
    pub fn render_frame_result_blocking(
        &self,
        registry: &NativeSourceRegistry,
        frame: &FrameResult,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        block_on(self.render_frame_result(registry, frame))
    }

    /// Synchronous daemon wrapper for scene, Program-transition, and FTB realization.
    ///
    /// # Errors
    ///
    /// Returns a typed project route, source, scene-composition, or transition failure.
    pub fn render_project_frame_result_blocking(
        &self,
        registry: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        block_on(self.render_project_frame_result(registry, project, frame))
    }

    /// Synchronous wrapper for
    /// [`Self::render_project_frame_result_with_stingers`].
    ///
    /// # Errors
    ///
    /// Returns the same failures as
    /// [`Self::render_project_frame_result_with_stingers`].
    pub fn render_project_frame_result_with_stingers_blocking(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        block_on(self.render_project_frame_result_with_stingers(registry, stingers, project, frame))
    }

    /// Synchronous wrapper for
    /// [`Self::render_project_frame_result_with_stingers_and_feeds`].
    ///
    /// # Errors
    ///
    /// Returns the same failures as the asynchronous call.
    pub fn render_project_frame_result_with_stingers_and_feeds_blocking(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        block_on(self.render_project_frame_result_with_stingers_and_feeds(
            registry, stingers, project, frame, feeds,
        ))
    }

    /// Synchronous wrapper for [`Self::render_project_outputs_with_stingers`].
    ///
    /// # Errors
    ///
    /// Returns the same failures as [`Self::render_project_outputs_with_stingers`].
    pub fn render_project_outputs_with_stingers_blocking(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
    ) -> Result<Vec<NativeOutputFrame>, NativeSourceRenderError> {
        block_on(self.render_project_outputs_with_stingers(registry, stingers, project, frame))
    }

    /// Synchronous wrapper for
    /// [`Self::render_project_outputs_with_stingers_and_feeds`].
    ///
    /// # Errors
    ///
    /// Returns the same failures as the asynchronous call.
    pub fn render_project_outputs_with_stingers_and_feeds_blocking(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        feeds: NativeFeedFrames<'_>,
    ) -> Result<Vec<NativeOutputFrame>, NativeSourceRenderError> {
        block_on(self.render_project_outputs_with_stingers_and_feeds(
            registry, stingers, project, frame, feeds,
        ))
    }

    /// Synchronous wrapper for
    /// [`Self::render_project_outputs_with_stingers_and_feeds_and_multiviews`].
    ///
    /// # Errors
    ///
    /// Returns the same failures as the asynchronous call.
    pub fn render_project_outputs_with_stingers_and_feeds_and_multiviews_blocking(
        &self,
        registry: &NativeSourceRegistry,
        stingers: &NativeSourceRegistry,
        project: &NativeProjectPlan,
        frame: &FrameResult,
        feeds: NativeFeedFrames<'_>,
        display_multiviews: &[Option<NativeDisplayMultiviewRequest>; 4],
    ) -> Result<NativeProjectRenderOutcome, NativeSourceRenderError> {
        block_on(
            self.render_project_outputs_with_stingers_and_feeds_and_multiviews(
                registry,
                stingers,
                project,
                frame,
                feeds,
                display_multiviews,
            ),
        )
    }

    /// Copies `texture` into a new full-frame texture for a feed to show on
    /// the next tick.
    ///
    /// # Errors
    ///
    /// Returns a typed compositor or GPU validation failure.
    pub fn copy_feed_texture_blocking(
        &self,
        dimensions: VideoDimensions,
        texture: &NativeTexture,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        block_on(self.copy_feed_texture(dimensions, texture))
    }

    #[allow(clippy::too_many_arguments)] // crop, effects, mask, opacity, and background mode
    pub(in crate::native_media) async fn crop_project_texture(
        &self,
        dimensions: VideoDimensions,
        crop: [u32; 4],
        effects: &[fm_model::LayerEffect],
        mask: Option<fm_model::RectMask>,
        opacity: u8,
        opaque_background: bool,
        texture: &NativeTexture,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let mut scene = CompositorScene::new(
            dimensions.width(),
            dimensions.height(),
            CompositorRgba8::new(0, 0, 0, if opaque_background { u8::MAX } else { 0 }),
        )
        .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let mut layer = SourceLayer::new(
            SourceId::new(0),
            0,
            Transform::new(
                0,
                0,
                dimensions.width(),
                dimensions.height(),
                CompositorRotation::Deg0,
            ),
        )
        .with_crop(fm_compositor::CropRect::new(
            crop[0], crop[1], crop[2], crop[3],
        ))
        .with_opacity(opacity);
        if let Some(mask) = mask {
            layer = layer.with_mask(
                CompositorRectMask::new(mask.x, mask.y, mask.width, mask.height)
                    .inverted(mask.invert),
            );
        }
        for effect in effects {
            layer = layer.with_effect(CompositorEffect::new(
                effect.name.clone(),
                effect.parameters.clone(),
            ));
        }
        scene.push_layer(layer);
        let (composition, _) = compile_scene(&scene, OutputTarget::Program)
            .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let sources = [NativeSourceFrame::new(SourceId::new(0), texture)];
        self.composition_renderer
            .render(&self.context, &composition, &sources)
            .await
            .map_err(NativeSourceRenderError::SceneCompositor)
    }

    pub(in crate::native_media) async fn copy_feed_texture(
        &self,
        dimensions: VideoDimensions,
        texture: &NativeTexture,
    ) -> Result<NativeTexture, NativeSourceRenderError> {
        let mut scene = CompositorScene::new(
            dimensions.width(),
            dimensions.height(),
            CompositorRgba8::new(0, 0, 0, u8::MAX),
        )
        .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        scene.push_layer(SourceLayer::new(
            SourceId::new(0),
            0,
            Transform::new(
                0,
                0,
                dimensions.width(),
                dimensions.height(),
                CompositorRotation::Deg0,
            ),
        ));
        let (composition, _) = compile_scene(&scene, OutputTarget::Program)
            .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let sources = [NativeSourceFrame::new(SourceId::new(0), texture)];
        self.composition_renderer
            .render(&self.context, &composition, &sources)
            .await
            .map_err(NativeSourceRenderError::SceneCompositor)
    }

    /// Renders a GPU-resident Cut, Fade, or Wipe between canonical RGBA16-float
    /// working frames. This production operation performs no CPU readback.
    ///
    /// # Errors
    ///
    /// Returns a typed compositor or GPU validation failure.
    pub async fn render_transition(
        &self,
        plan: TransitionPlan,
        from: &NativeWorkingFrame,
        to: &NativeWorkingFrame,
    ) -> Result<NativeTexture, NativeMediaError> {
        self.renderer
            .render(&self.context, plan, from.texture(), to.texture())
            .await
            .map_err(Into::into)
    }

    /// Creates a reusable fixed-size SDR Program readback owner on this
    /// runtime's context.
    ///
    /// Nonzero dimensions are further validated against the selected native
    /// adapter's texture limits by the existing GPU target API.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU target or SDR transform pipeline failure.
    pub async fn create_program_readback(
        &self,
        width: NonZeroU32,
        height: NonZeroU32,
    ) -> Result<NativeProgramReadback, NativeMediaError> {
        let target = self
            .context
            .create_rgba8_render_target(width.get(), height.get())
            .await?;
        let transform = NativeSdrOutputTransform::new(&self.context).await?;
        Ok(NativeProgramReadback { target, transform })
    }

    /// Synchronously creates a reusable fixed-size SDR Program readback owner.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU target or SDR transform pipeline failure.
    pub fn create_program_readback_blocking(
        &self,
        width: NonZeroU32,
        height: NonZeroU32,
    ) -> Result<NativeProgramReadback, NativeMediaError> {
        block_on(self.create_program_readback(width, height))
    }

    /// Transforms canonical `Rgba16Float` Program light to explicit
    /// sRGB-encoded Rec.709 in the owner's reusable `Rgba8Unorm` target, then
    /// returns tightly packed RGBA8 pixels.
    ///
    /// Existing transform and readback APIs validate source format, source and
    /// owner context, target role, and dimensions. This correctness path polls
    /// and maps synchronously and may block for up to the native readback
    /// timeout. Its exclusive owner borrow keeps transform plus readback
    /// single-flight for the reusable target. It is not a zero-copy production
    /// encoder bridge.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU ownership, format, submission, polling, mapping,
    /// timeout, or layout failure.
    pub async fn readback_program(
        &self,
        owner: &mut NativeProgramReadback,
        program: &NativeTexture,
    ) -> Result<DiagnosticReadback, NativeMediaError> {
        owner
            .transform
            .transform(&self.context, program, &owner.target)
            .await?;
        self.context
            .readback_rgba8(&owner.target)
            .await
            .map_err(Into::into)
    }

    /// Synchronous wrapper for [`Self::readback_program`].
    ///
    /// This blocking correctness path may wait for up to the native readback
    /// timeout and is not a zero-copy production encoder bridge.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU ownership, format, submission, polling, mapping,
    /// timeout, or layout failure.
    pub fn readback_program_blocking(
        &self,
        owner: &mut NativeProgramReadback,
        program: &NativeTexture,
    ) -> Result<DiagnosticReadback, NativeMediaError> {
        block_on(self.readback_program(owner, program))
    }

    /// Transforms canonical `Rgba16Float` light to sRGB-encoded Rec.709 in
    /// the owner's reusable `Rgba8Unorm` target, exactly as
    /// [`Self::readback_program`] does, then starts a nonblocking readback
    /// of that target into a pooled staging buffer. Nothing here waits for
    /// the GPU; finish it with [`Self::poll_program_readback`].
    ///
    /// Queue order keeps the readback's pixels even when the owner's target
    /// is rewritten before it finishes, but a caller should keep one
    /// readback in flight per owner so the staging pool stays bounded.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU ownership, format, submission, or validation
    /// failure.
    pub fn begin_program_readback(
        &self,
        owner: &NativeProgramReadback,
        program: &NativeTexture,
    ) -> Result<NativePendingReadback, NativeMediaError> {
        block_on(async {
            owner
                .transform
                .transform(&self.context, program, &owner.target)
                .await?;
            Ok::<_, NativeMediaError>(self.context.begin_readback(&owner.target).await?)
        })
    }

    /// Checks once, without blocking, whether a readback begun by
    /// [`Self::begin_program_readback`] finished; its RGBA8 pixels come
    /// back tightly packed.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU polling, mapping, or layout failure.
    pub fn poll_program_readback(
        &self,
        pending: NativePendingReadback,
    ) -> Result<NativeReadbackPoll, NativeMediaError> {
        self.context.poll_readback(pending).map_err(Into::into)
    }

    /// Places canonical Program light into the owner's reusable `Rgba8Unorm`
    /// target with an explicit [`fm_types::OutputScaling`] policy, exactly as
    /// a display output places it on its surface. This submits GPU work only.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU ownership, format, or submission failure.
    pub fn present_program_scaled_blocking(
        &self,
        owner: &NativeProgramReadback,
        program: &NativeTexture,
        scaling: fm_types::OutputScaling,
    ) -> Result<(), NativeMediaError> {
        block_on(
            owner
                .transform
                .transform_scaled(&self.context, program, &owner.target, scaling),
        )
        .map_err(Into::into)
    }

    /// Reads back the owner's target as last written by
    /// [`Self::present_program_scaled_blocking`].
    ///
    /// This blocking correctness path may wait for up to the native readback
    /// timeout and exists for diagnostics and tests.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU polling, mapping, timeout, or layout failure.
    pub fn readback_presented_blocking(
        &self,
        owner: &NativeProgramReadback,
    ) -> Result<DiagnosticReadback, NativeMediaError> {
        block_on(self.context.readback_rgba8(&owner.target)).map_err(Into::into)
    }

    /// Returns portable adapter identification for diagnostics and tests.
    #[must_use]
    pub const fn diagnostic_adapter_info(&self) -> &NativeAdapterInfo {
        self.context.adapter_info()
    }

    /// Encodes the latched picture `playback` holds for frozen `input` as a
    /// PNG (SW-016), or `None` when the input is not frozen.
    ///
    /// The source's working light is transformed to sRGB-encoded Rec.709 and
    /// read back on a fresh reusable target, so the still matches what the
    /// Program composite shows. This blocking correctness path may wait for
    /// the readback timeout and is intended for operator-triggered capture,
    /// never per-frame rendering.
    ///
    /// # Errors
    ///
    /// Returns the GPU readback, frame-layout, or PNG encoding failure as
    /// text.
    pub fn capture_frozen_still_blocking(
        &self,
        playback: &NativeSourcePlayback,
        input: InputId,
    ) -> Result<Option<CapturedStill>, String> {
        let Some(texture) = playback.frozen_texture(input) else {
            return Ok(None);
        };
        self.capture_texture_still_blocking(texture).map(Some)
    }

    /// Encodes one composed texture as an sRGB PNG, the cache form used by
    /// frozen stills and persisted feed pictures (IN-025).
    ///
    /// # Errors
    ///
    /// Returns the GPU readback, frame-layout, or PNG encoding failure as
    /// text.
    pub fn capture_texture_still_blocking(
        &self,
        texture: &NativeTexture,
    ) -> Result<CapturedStill, String> {
        let width = core::num::NonZeroU32::new(texture.width())
            .ok_or_else(|| "the picture has no width".to_owned())?;
        let height = core::num::NonZeroU32::new(texture.height())
            .ok_or_else(|| "the picture has no height".to_owned())?;
        let mut owner = self
            .create_program_readback_blocking(width, height)
            .map_err(|error| error.to_string())?;
        let readback = self
            .readback_program_blocking(&mut owner, texture)
            .map_err(|error| error.to_string())?;
        let frame = fm_video::ImageFrame::new(
            readback.width,
            readback.height,
            readback.stride as usize,
            readback.rgba,
        )
        .map_err(|error| error.to_string())?;
        let png = fm_video::encode_png_rgba8_srgb_compressed(&frame)
            .map_err(|error| error.to_string())?;
        Ok(CapturedStill {
            width: readback.width,
            height: readback.height,
            png,
        })
    }

    /// Reads a native texture back to CPU memory for diagnostics and tests.
    /// Production preroll and rendering never call this method.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU polling, mapping, or validation failure.
    pub async fn diagnostic_readback(
        &self,
        texture: &NativeTexture,
    ) -> Result<NativeTextureReadback, NativeMediaError> {
        self.context.readback(texture).await.map_err(Into::into)
    }
}
