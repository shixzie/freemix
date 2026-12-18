//! Native media runtime construction, safe-area guides, frame accounting, and
//! shared runtime error/preroll types.

use std::{
    error::Error,
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering as AtomicOrdering},
    },
};

use fm_color::{NativeImportError, NativeImportNormalizer, NativeWorkingFrame};
use fm_compositor::{
    NativeCompositionError, NativeCompositionRenderer, NativeFadeToBlackError,
    NativeFadeToBlackRenderer, NativeGradeError, NativeGradeRenderer,
    NativeMultiviewOverlayRenderer, NativeSourceFrame, NativeStingerError, NativeStingerRenderer,
    NativeTransitionError, NativeTransitionRenderer, OutputTarget, PlanError, ROUTED_GUIDE_COLOR,
    Rgba8 as CompositorRgba8, Rotation as CompositorRotation, Scene as CompositorScene, SourceId,
    SourceLayer, Transform, compile_scene, route_guides,
};
use fm_frame::AudioBlock;
use fm_gpu::{NativeBackend, NativeContext, NativeGpuError, NativeTexture};
use fm_types::SafeAreaGuideSelection;

use super::super::block_on;
use super::render::NativeSourceRenderError;
use super::{NATIVE_PROJECT_IN_FLIGHT_SLOTS, NativeMediaRuntime};

/// GPU-normalized video frames and decoded audio from one bounded preroll.
pub struct NativeMediaPreroll {
    pub(super) video: Vec<NativeWorkingFrame>,
    pub(super) audio: Vec<AudioBlock>,
}

impl NativeMediaPreroll {
    /// Returns the canonical GPU-resident video frames.
    #[must_use]
    pub fn video(&self) -> &[NativeWorkingFrame] {
        &self.video
    }

    /// Returns the decoded audio blocks without modification.
    #[must_use]
    pub fn audio(&self) -> &[AudioBlock] {
        &self.audio
    }

    /// Consumes the preroll into its GPU video frames and decoded audio blocks.
    #[must_use]
    pub fn into_parts(self) -> (Vec<NativeWorkingFrame>, Vec<AudioBlock>) {
        (self.video, self.audio)
    }
}

/// Aggregate failures from native media setup and execution.
#[derive(Debug)]
pub enum NativeMediaError {
    Ffmpeg(fm_codec_ffmpeg::Error),
    Gpu(NativeGpuError),
    Color(NativeImportError),
    SceneCompositor(NativeCompositionError),
    Compositor(NativeTransitionError),
    Stinger(NativeStingerError),
    FadeToBlack(NativeFadeToBlackError),
    Grade(NativeGradeError),
    SafeArea(fm_compositor::SafeAreaError),
    Plan(PlanError),
}

impl fmt::Display for NativeMediaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ffmpeg(error) => write!(formatter, "local media decode failed: {error}"),
            Self::Gpu(error) => write!(formatter, "native GPU setup or diagnostic failed: {error}"),
            Self::Color(error) => write!(formatter, "native color normalization failed: {error}"),
            Self::SceneCompositor(error) => {
                write!(formatter, "native scene composition failed: {error}")
            }
            Self::Compositor(error) => write!(formatter, "native composition failed: {error}"),
            Self::Stinger(error) => write!(formatter, "native Stinger setup failed: {error}"),
            Self::FadeToBlack(error) => {
                write!(formatter, "native Fade-to-Black setup failed: {error}")
            }
            Self::Grade(error) => write!(formatter, "native colour grade setup failed: {error}"),
            Self::SafeArea(error) => {
                write!(formatter, "native safe-area guide routing failed: {error}")
            }
            Self::Plan(error) => write!(formatter, "native composition plan failed: {error}"),
        }
    }
}

impl Error for NativeMediaError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Ffmpeg(error) => Some(error),
            Self::Gpu(error) => Some(error),
            Self::Color(error) => Some(error),
            Self::SceneCompositor(error) => Some(error),
            Self::Compositor(error) => Some(error),
            Self::Stinger(error) => Some(error),
            Self::FadeToBlack(error) => Some(error),
            Self::Grade(error) => Some(error),
            Self::SafeArea(error) => Some(error),
            Self::Plan(error) => Some(error),
        }
    }
}

impl From<NativeGradeError> for NativeMediaError {
    fn from(value: NativeGradeError) -> Self {
        Self::Grade(value)
    }
}

impl From<fm_compositor::SafeAreaError> for NativeMediaError {
    fn from(value: fm_compositor::SafeAreaError) -> Self {
        Self::SafeArea(value)
    }
}

impl From<fm_codec_ffmpeg::Error> for NativeMediaError {
    fn from(value: fm_codec_ffmpeg::Error) -> Self {
        Self::Ffmpeg(value)
    }
}

impl From<NativeGpuError> for NativeMediaError {
    fn from(value: NativeGpuError) -> Self {
        Self::Gpu(value)
    }
}

impl From<NativeImportError> for NativeMediaError {
    fn from(value: NativeImportError) -> Self {
        Self::Color(value)
    }
}

impl From<NativeTransitionError> for NativeMediaError {
    fn from(value: NativeTransitionError) -> Self {
        Self::Compositor(value)
    }
}

impl From<NativeStingerError> for NativeMediaError {
    fn from(value: NativeStingerError) -> Self {
        Self::Stinger(value)
    }
}

impl From<NativeCompositionError> for NativeMediaError {
    fn from(value: NativeCompositionError) -> Self {
        Self::SceneCompositor(value)
    }
}

impl From<NativeFadeToBlackError> for NativeMediaError {
    fn from(value: NativeFadeToBlackError) -> Self {
        Self::FadeToBlack(value)
    }
}

/// One routed-guide overlay in premultiplied linear RGBA16-float: clear
/// everywhere except the one-pixel outlines of `selection`'s guides, drawn
/// in [`ROUTED_GUIDE_COLOR`] (opaque yellow, linear `(1, 1, 0, 1)`).
pub(in crate::native_media) fn guide_overlay_rgba16f(
    selection: &SafeAreaGuideSelection,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, fm_compositor::SafeAreaError> {
    const YELLOW: [u16; 4] = [0x3c00, 0x3c00, 0x0000, 0x3c00];
    const CLEAR: [u16; 4] = [0; 4];
    let stride = usize::try_from(width)
        .ok()
        .and_then(|width| width.checked_mul(4))
        .ok_or(fm_compositor::SafeAreaError::Frame)?;
    let len = stride
        .checked_mul(usize::try_from(height).map_err(|_| fm_compositor::SafeAreaError::Frame)?)
        .ok_or(fm_compositor::SafeAreaError::Frame)?;
    let clear = fm_video::ImageFrame::new(width, height, stride, vec![0; len])
        .map_err(|_| fm_compositor::SafeAreaError::Frame)?;
    let drawn = route_guides(&clear, selection, OutputTarget::Program, ROUTED_GUIDE_COLOR)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(
            drawn
                .pixels()
                .len()
                .checked_mul(2)
                .ok_or(fm_compositor::SafeAreaError::Frame)?,
        )
        .map_err(|_| fm_compositor::SafeAreaError::Frame)?;
    for pixel in drawn.pixels().chunks_exact(4) {
        let bits = if pixel[3] == 0 { CLEAR } else { YELLOW };
        for value in bits {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    Ok(bytes)
}

/// The last routed guide overlay texture uploaded for GPU display routing.
pub(in crate::native_media) struct GuideOverlayCache {
    selection: SafeAreaGuideSelection,
    width: u32,
    height: u32,
    texture: Arc<NativeTexture>,
}

/// Completion and slot accounting for bounded native project rendering.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NativeProjectFrameTelemetry {
    pub frames_submitted: u64,
    pub completion_waits: u64,
    pub in_flight_slots: usize,
    pub peak_in_flight_slots: usize,
}

#[derive(Default)]
pub(in crate::native_media) struct NativeProjectFrameState {
    telemetry: NativeProjectFrameTelemetry,
}

pub(in crate::native_media) struct NativeProjectRenderGuard<'a>(&'a AtomicBool);

impl Drop for NativeProjectRenderGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, AtomicOrdering::Release);
    }
}

impl NativeMediaRuntime {
    /// Synchronously creates a native runtime without requiring an async
    /// executor. The calling thread remains the runtime owner.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU, color-pipeline, or compositor-pipeline failure.
    pub fn new_blocking(
        backends: impl IntoIterator<Item = NativeBackend>,
    ) -> Result<Self, NativeMediaError> {
        block_on(Self::new(backends))
    }

    /// Selects an adapter from `backends` and compiles both native pipelines on
    /// the resulting single context.
    ///
    /// # Errors
    ///
    /// Returns a typed GPU, color-pipeline, or compositor-pipeline failure.
    pub async fn new(
        backends: impl IntoIterator<Item = NativeBackend>,
    ) -> Result<Self, NativeMediaError> {
        let context = NativeContext::new(backends).await?;
        Self::from_context(context).await
    }

    /// Synchronously compiles the native media pipelines on an existing context.
    ///
    /// # Errors
    ///
    /// Returns a typed color-pipeline or compositor-pipeline failure.
    pub fn from_context_blocking(context: NativeContext) -> Result<Self, NativeMediaError> {
        block_on(Self::from_context(context))
    }

    /// Compiles both native media pipelines on an existing context.
    ///
    /// # Errors
    ///
    /// Returns a typed color-pipeline or compositor-pipeline failure.
    pub async fn from_context(context: NativeContext) -> Result<Self, NativeMediaError> {
        let normalizer = NativeImportNormalizer::new(&context).await?;
        let composition_renderer = NativeCompositionRenderer::new(&context).await?;
        let multiview_overlays = NativeMultiviewOverlayRenderer::new(&context).await?;
        let renderer = NativeTransitionRenderer::new(&context).await?;
        let stinger_renderer = NativeStingerRenderer::new(&context).await?;
        let fade_to_black_renderer = NativeFadeToBlackRenderer::new(&context).await?;
        let grade_renderer = NativeGradeRenderer::new(&context).await?;
        Ok(Self {
            context,
            normalizer,
            composition_renderer,
            multiview_overlays,
            renderer,
            stinger_renderer,
            fade_to_black_renderer,
            grade_renderer,
            project_rendering: AtomicBool::new(false),
            project_frames: Mutex::new(NativeProjectFrameState::default()),
            safe_area_guides: Mutex::new(SafeAreaGuideSelection::default()),
            guide_overlay: Mutex::new(None),
        })
    }

    /// Returns the context shared by import and compositor resources.
    #[must_use]
    pub const fn context(&self) -> &NativeContext {
        &self.context
    }

    /// Replaces the project's operator safe-area guide selection used when
    /// native output readbacks are routed to non-operator outputs (SW-014).
    pub fn set_safe_area_guides(&self, guides: SafeAreaGuideSelection) {
        *self
            .safe_area_guides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = guides;
        *self
            .guide_overlay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// Burns the explicitly routed safe-area guides into one native RGB(A)
    /// readback when the project routes guides to non-operator outputs.
    /// A selection with `outputs` off leaves the pixels untouched.
    ///
    /// # Errors
    ///
    /// Returns the guide geometry, frame layout, or routing failure; a routed
    /// selection that cannot be drawn is refused rather than skipped.
    pub fn route_safe_area_guides(
        &self,
        width: u32,
        height: u32,
        stride: usize,
        bytes: &mut Vec<u8>,
    ) -> Result<(), NativeMediaError> {
        let selection = *self
            .safe_area_guides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !selection.outputs || selection.is_empty() {
            return Ok(());
        }
        let frame = fm_video::ImageFrame::new(width, height, stride, std::mem::take(bytes))
            .map_err(|_| fm_compositor::SafeAreaError::Frame)?;
        match route_guides(&frame, &selection, OutputTarget::Record, ROUTED_GUIDE_COLOR) {
            Ok(routed) => {
                *bytes = routed.pixels().to_vec();
                Ok(())
            }
            Err(error) => {
                *bytes = frame.pixels().to_vec();
                Err(error.into())
            }
        }
    }

    /// Burns the explicitly routed safe-area guides into a GPU-resident
    /// compositor texture for full-screen display presentation (SW-014).
    /// Returns `None` when the selection is not routed to outputs or is
    /// empty, leaving the caller to present `texture` unchanged.
    ///
    /// # Errors
    ///
    /// Returns the guide geometry, GPU upload, or composition failure; a
    /// routed selection that cannot be drawn is refused rather than skipped.
    pub async fn route_safe_area_guides_texture(
        &self,
        texture: &NativeTexture,
    ) -> Result<Option<NativeTexture>, NativeMediaError> {
        let selection = *self
            .safe_area_guides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !selection.outputs || selection.is_empty() {
            return Ok(None);
        }
        let width = texture.width();
        let height = texture.height();
        let overlay = self
            .guide_overlay_texture(&selection, width, height)
            .await?;
        let mut scene = CompositorScene::new(width, height, CompositorRgba8::new(0, 0, 0, 0))
            .map_err(|_| fm_compositor::SafeAreaError::Frame)?;
        let full_frame = Transform::new(0, 0, width, height, CompositorRotation::Deg0);
        scene.push_layer(SourceLayer::new(SourceId::new(0), 0, full_frame));
        scene.push_layer(SourceLayer::new(SourceId::new(1), 1, full_frame));
        let (plan, _) =
            compile_scene(&scene, OutputTarget::Program).map_err(NativeMediaError::Plan)?;
        let sources = [
            NativeSourceFrame::new(SourceId::new(0), texture),
            NativeSourceFrame::new(SourceId::new(1), overlay.as_ref()),
        ];
        self.composition_renderer
            .render(&self.context, &plan, &sources)
            .await
            .map(Some)
            .map_err(Into::into)
    }

    /// Synchronous wrapper for [`Self::route_safe_area_guides_texture`].
    ///
    /// # Errors
    ///
    /// Returns the same guide, GPU, or composition failure as the async form.
    pub fn route_safe_area_guides_texture_blocking(
        &self,
        texture: &NativeTexture,
    ) -> Result<Option<NativeTexture>, NativeMediaError> {
        block_on(self.route_safe_area_guides_texture(texture))
    }

    pub(in crate::native_media) async fn guide_overlay_texture(
        &self,
        selection: &SafeAreaGuideSelection,
        width: u32,
        height: u32,
    ) -> Result<Arc<NativeTexture>, NativeMediaError> {
        if let Some(cache) = self
            .guide_overlay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            && cache.selection == *selection
            && cache.width == width
            && cache.height == height
        {
            return Ok(Arc::clone(&cache.texture));
        }
        let stride = usize::try_from(width)
            .ok()
            .and_then(|width| width.checked_mul(8))
            .ok_or(fm_compositor::SafeAreaError::Frame)?;
        let bytes = guide_overlay_rgba16f(selection, width, height)?;
        let texture = Arc::new(
            self.context
                .upload_rgba16_float(width, height, stride, &bytes)
                .await?,
        );
        *self
            .guide_overlay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(GuideOverlayCache {
            selection: *selection,
            width,
            height,
            texture: Arc::clone(&texture),
        });
        Ok(texture)
    }
}

impl NativeMediaRuntime {
    /// Returns bounded project-frame completion and slot accounting.
    #[must_use]
    pub fn project_frame_telemetry(&self) -> NativeProjectFrameTelemetry {
        self.project_frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .telemetry
    }

    pub(in crate::native_media) fn acquire_project_render(
        &self,
    ) -> Result<NativeProjectRenderGuard<'_>, NativeSourceRenderError> {
        self.project_rendering
            .compare_exchange(
                false,
                true,
                AtomicOrdering::Acquire,
                AtomicOrdering::Relaxed,
            )
            .map_err(|_| NativeSourceRenderError::ConcurrentProjectRender)?;
        Ok(NativeProjectRenderGuard(&self.project_rendering))
    }

    pub(in crate::native_media) fn complete_in_flight_project_frame(
        &self,
    ) -> Result<(), NativeSourceRenderError> {
        let occupied = self
            .project_frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .telemetry
            .in_flight_slots;
        if occupied == 0 {
            return Ok(());
        }
        self.context
            .wait_for_submitted_work()
            .map_err(NativeSourceRenderError::Completion)?;
        let mut state = self
            .project_frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.telemetry.in_flight_slots = 0;
        state.telemetry.completion_waits = state
            .telemetry
            .completion_waits
            .checked_add(1)
            .ok_or(NativeSourceRenderError::ResourceBounds)?;
        Ok(())
    }

    pub(in crate::native_media) fn begin_project_frame(
        &self,
    ) -> Result<NativeProjectRenderGuard<'_>, NativeSourceRenderError> {
        let guard = self.acquire_project_render()?;
        self.complete_in_flight_project_frame()?;
        let mut state = self
            .project_frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.telemetry.in_flight_slots = NATIVE_PROJECT_IN_FLIGHT_SLOTS;
        state.telemetry.peak_in_flight_slots = state
            .telemetry
            .peak_in_flight_slots
            .max(NATIVE_PROJECT_IN_FLIGHT_SLOTS);
        Ok(guard)
    }

    pub(in crate::native_media) fn finish_project_frame(
        &self,
    ) -> Result<(), NativeSourceRenderError> {
        let mut state = self
            .project_frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.telemetry.frames_submitted = state
            .telemetry
            .frames_submitted
            .checked_add(1)
            .ok_or(NativeSourceRenderError::ResourceBounds)?;
        Ok(())
    }

    /// Waits for the current bounded project-frame slot to complete and frees it.
    ///
    /// # Errors
    ///
    /// Returns a concurrent-render, GPU completion, or accounting failure.
    pub fn complete_project_frame_blocking(&self) -> Result<(), NativeSourceRenderError> {
        let _guard = self.acquire_project_render()?;
        self.complete_in_flight_project_frame()
    }
}
