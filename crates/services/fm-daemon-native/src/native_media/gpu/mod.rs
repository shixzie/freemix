//! Native GPU runtime: shared context, grades, source rings, and rendering.

use std::sync::{Mutex, atomic::AtomicBool};

use fm_color::NativeImportNormalizer;
use fm_compositor::{
    NativeCompositionRenderer, NativeFadeToBlackRenderer, NativeGradeRenderer,
    NativeMultiviewOverlayRenderer, NativeStingerRenderer, NativeTransitionRenderer,
};
use fm_gpu::NativeContext;
use fm_types::SafeAreaGuideSelection;

pub(super) mod grades;
pub(super) mod render;
pub(super) mod runtime;
pub(super) mod source;

use runtime::{GuideOverlayCache, NativeProjectFrameState};

pub(in crate::native_media) const RGBA16_FLOAT_BYTES_PER_PIXEL: u64 = 8;
pub(in crate::native_media) const NATIVE_PROJECT_IN_FLIGHT_SLOTS: usize = 1;
pub(in crate::native_media) const SOURCE_REFILL_LOW_WATERMARK: usize = 4;
pub(in crate::native_media) const SOURCE_REFILL_MAX_PAGE: u32 = 4;

pub use grades::NativeProjectGrades;
pub use render::{
    NativeDisplayMultiviewRequest, NativeOutputFrame, NativeProgramReadback,
    NativeProjectRenderOutcome, NativeSourceRenderError,
};
pub use runtime::{NativeMediaError, NativeMediaPreroll, NativeProjectFrameTelemetry};
pub use source::{
    CapturedStill, NativeLatestFrames, NativeResolvedSource, NativeSlideLayer, NativeSourceError,
    NativeSourceLimits, NativeSourcePlayback, NativeSourcePlaybackError,
    NativeSourcePreflightError, NativeSourceRegistry,
};

pub(super) use render::{
    NativeOverlaySource, NativeProgramOverlay, NativeProjectMixPlan, native_project_mix_plan,
};
pub(super) use source::stinger_frame_deadline;

/// One native context shared by import, scene, transition, and FTB executors.
pub struct NativeMediaRuntime {
    pub(in crate::native_media) context: NativeContext,
    pub(in crate::native_media) normalizer: NativeImportNormalizer,
    composition_renderer: NativeCompositionRenderer,
    multiview_overlays: NativeMultiviewOverlayRenderer,
    renderer: NativeTransitionRenderer,
    stinger_renderer: NativeStingerRenderer,
    fade_to_black_renderer: NativeFadeToBlackRenderer,
    grade_renderer: NativeGradeRenderer,
    project_rendering: AtomicBool,
    project_frames: Mutex<NativeProjectFrameState>,
    safe_area_guides: Mutex<SafeAreaGuideSelection>,
    guide_overlay: Mutex<Option<GuideOverlayCache>>,
}
