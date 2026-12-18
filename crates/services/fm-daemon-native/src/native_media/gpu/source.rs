//! GPU-resident source rings: limits, validation, preflight, decode worker,
//! playback servicing, and slide layers.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    },
    thread,
};

use fm_clock::{ClockTime, FrameCadence};
#[cfg(test)]
use fm_codec_ffmpeg::SequenceRequest;
use fm_codec_ffmpeg::{
    Adapter, DecodeRequest, DecodedVideoWindow, LocalVideoDecoder, StreamSelector,
};
use fm_color::{NativeImportError, NativeWorkingFrame};
use fm_compositor::{
    NativeSourceFrame, OutputTarget, Rgba8 as CompositorRgba8, Rotation as CompositorRotation,
    Scene as CompositorScene, SourceId, SourceLayer, Transform, compile_scene,
};
use fm_frame::{ClockDomainId, CpuVideoFrame, MediaTiming};
use fm_gpu::NativeTexture;
use fm_types::{FrameRate, InputId, SceneId};

use super::super::NativeProjectPlan;
use super::super::block_on;
use super::super::plan::{NativeFeedFrames, NativeVideoRoute};
use super::render::NativeSourceRenderError;
use super::runtime::{NativeMediaError, NativeMediaPreroll};
use super::{
    NativeMediaRuntime, RGBA16_FLOAT_BYTES_PER_PIXEL, SOURCE_REFILL_LOW_WATERMARK,
    SOURCE_REFILL_MAX_PAGE,
};

/// Resource bounds for GPU-resident native source rings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeSourceLimits {
    pub max_media_inputs: usize,
    pub max_video_frames_per_source: NonZeroU32,
    pub max_retained_rgba16f_bytes: u64,
}

impl NativeSourceLimits {
    pub const DEFAULT_MAX_MEDIA_INPUTS: usize = 64;
    pub const DEFAULT_MAX_VIDEO_FRAMES_PER_SOURCE: NonZeroU32 = match NonZeroU32::new(8) {
        Some(frames) => frames,
        None => NonZeroU32::MIN,
    };
    pub const DEFAULT_MAX_RETAINED_RGBA16F_BYTES: u64 = 512 * 1024 * 1024;
}

impl Default for NativeSourceLimits {
    fn default() -> Self {
        Self {
            max_media_inputs: Self::DEFAULT_MAX_MEDIA_INPUTS,
            max_video_frames_per_source: Self::DEFAULT_MAX_VIDEO_FRAMES_PER_SOURCE,
            max_retained_rgba16f_bytes: Self::DEFAULT_MAX_RETAINED_RGBA16F_BYTES,
        }
    }
}

/// A fully resolved native playback source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeResolvedSource {
    LocalVideo {
        input: InputId,
        path: PathBuf,
    },
    RetainedFrame {
        input: InputId,
        frame: CpuVideoFrame,
    },
    LiveFrame {
        input: InputId,
        frame: CpuVideoFrame,
    },
}

impl NativeResolvedSource {
    /// Returns the full-width input identity of this source.
    #[must_use]
    pub const fn input(&self) -> InputId {
        match self {
            Self::LocalVideo { input, .. }
            | Self::RetainedFrame { input, .. }
            | Self::LiveFrame { input, .. } => *input,
        }
    }
}

/// Pure source-registry validation failures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeSourceError {
    TooManySources {
        actual: usize,
        maximum: usize,
    },
    TooManyFrames {
        input: InputId,
        actual: usize,
        maximum: u32,
    },
    DuplicateSource(InputId),
    FrameByteSizeOverflow {
        input: InputId,
        width: u32,
        height: u32,
    },
    RetainedBytesExceeded {
        required: u64,
        maximum: u64,
    },
    DimensionMismatch {
        input: InputId,
        expected_width: u32,
        expected_height: u32,
        actual_width: u32,
        actual_height: u32,
    },
    InvalidTimeline {
        input: InputId,
    },
}

impl fmt::Display for NativeSourceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManySources { actual, maximum } => {
                write!(formatter, "source count {actual} exceeds limit {maximum}")
            }
            Self::TooManyFrames {
                input,
                actual,
                maximum,
            } => write!(
                formatter,
                "source {input} frame count {actual} exceeds limit {maximum}"
            ),
            Self::DuplicateSource(input) => {
                write!(formatter, "source {input} is already registered")
            }
            Self::FrameByteSizeOverflow {
                input,
                width,
                height,
            } => write!(
                formatter,
                "source {input} dimensions {width}x{height} overflow the RGBA16F byte charge"
            ),
            Self::RetainedBytesExceeded { required, maximum } => write!(
                formatter,
                "retained RGBA16F bytes {required} exceed limit {maximum}"
            ),
            Self::DimensionMismatch {
                input,
                expected_width,
                expected_height,
                actual_width,
                actual_height,
            } => write!(
                formatter,
                "source {input} dimensions {actual_width}x{actual_height} do not match {expected_width}x{expected_height}"
            ),
            Self::InvalidTimeline { input } => {
                write!(formatter, "source {input} has an invalid video timeline")
            }
        }
    }
}

impl Error for NativeSourceError {}

/// Failures while decoding and uploading a bounded source prefix.
#[derive(Debug)]
pub enum NativeSourcePreflightError {
    Source(NativeSourceError),
    Decode {
        input: InputId,
        error: fm_codec_ffmpeg::Error,
    },
    DecodeContract {
        input: InputId,
        video_frames: usize,
        audio_blocks: usize,
    },
    Normalize {
        input: InputId,
        error: NativeImportError,
    },
    CodecAdapterRequired {
        input: InputId,
    },
    WorkerUnavailable,
}

impl fmt::Display for NativeSourcePreflightError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(error) => error.fmt(formatter),
            Self::Decode { input, error } => {
                write!(
                    formatter,
                    "source {input} video preflight decode failed: {error}"
                )
            }
            Self::DecodeContract {
                input,
                video_frames,
                audio_blocks,
            } => write!(
                formatter,
                "source {input} preflight returned {video_frames} video frames and {audio_blocks} audio blocks; expected a nonempty bounded video prefix and no audio"
            ),
            Self::Normalize { input, error } => {
                write!(
                    formatter,
                    "source {input} native normalization failed: {error}"
                )
            }
            Self::CodecAdapterRequired { input } => {
                write!(
                    formatter,
                    "source {input} requires a local video codec adapter"
                )
            }
            Self::WorkerUnavailable => {
                formatter.write_str("native source decode worker could not be started")
            }
        }
    }
}

impl Error for NativeSourcePreflightError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Source(error) => Some(error),
            Self::Decode { error, .. } => Some(error),
            Self::Normalize { error, .. } => Some(error),
            Self::DecodeContract { .. }
            | Self::CodecAdapterRequired { .. }
            | Self::WorkerUnavailable => None,
        }
    }
}

impl From<NativeSourceError> for NativeSourcePreflightError {
    fn from(value: NativeSourceError) -> Self {
        Self::Source(value)
    }
}

/// Fatal failures while pumping bounded native source playback.
#[derive(Debug)]
pub enum NativeSourcePlaybackError {
    Source(NativeSourceError),
    Decode {
        input: InputId,
        error: fm_codec_ffmpeg::Error,
    },
    DecodeContract {
        input: InputId,
    },
    Normalize {
        input: InputId,
        error: NativeImportError,
    },
    WorkerDisconnected,
    WorkerPanicked,
    WorkerQueueFull,
    SourceNotLive {
        input: InputId,
    },
    MissingSource {
        input: InputId,
    },
    StingerSourceNotFullyPreloaded {
        input: InputId,
        retained_frames: usize,
        maximum_frames: u32,
    },
    StingerSourceIsLive {
        input: InputId,
    },
    Failed,
}

impl fmt::Display for NativeSourcePlaybackError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(error) => error.fmt(formatter),
            Self::Decode { input, error } => {
                write!(
                    formatter,
                    "source {input} video refill decode failed: {error}"
                )
            }
            Self::DecodeContract { input } => {
                write!(
                    formatter,
                    "source {input} video refill violated the decode contract"
                )
            }
            Self::Normalize { input, error } => {
                write!(
                    formatter,
                    "source {input} native refill normalization failed: {error}"
                )
            }
            Self::WorkerDisconnected => {
                formatter.write_str("native source decode worker disconnected")
            }
            Self::WorkerPanicked => formatter.write_str("native source decode worker panicked"),
            Self::WorkerQueueFull => formatter
                .write_str("native source decode worker request queue is unexpectedly full"),
            Self::SourceNotLive { input } => {
                write!(formatter, "source {input} is not a live video source")
            }
            Self::MissingSource { input } => {
                write!(formatter, "source {input} is not registered")
            }
            Self::StingerSourceNotFullyPreloaded {
                input,
                retained_frames,
                maximum_frames,
            } => write!(
                formatter,
                "Stinger source {input} did not reach end of stream within {retained_frames} retained frames; maximum is {maximum_frames}"
            ),
            Self::StingerSourceIsLive { input } => {
                write!(formatter, "Stinger source {input} is a live video source")
            }
            Self::Failed => formatter.write_str("native source playback previously failed"),
        }
    }
}

impl Error for NativeSourcePlaybackError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Source(error) => Some(error),
            Self::Decode { error, .. } => Some(error),
            Self::Normalize { error, .. } => Some(error),
            Self::DecodeContract { .. }
            | Self::WorkerDisconnected
            | Self::WorkerPanicked
            | Self::WorkerQueueFull
            | Self::SourceNotLive { .. }
            | Self::MissingSource { .. }
            | Self::StingerSourceNotFullyPreloaded { .. }
            | Self::StingerSourceIsLive { .. }
            | Self::Failed => None,
        }
    }
}

impl From<NativeSourceError> for NativeSourcePlaybackError {
    fn from(value: NativeSourceError) -> Self {
        Self::Source(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) enum NativeVideoSourceKind {
    Decoded,
    Retained,
    Live,
}

pub(in crate::native_media) struct NativeVideoPrefix {
    pub(in crate::native_media) frames: Vec<NativeWorkingFrame>,
    pub(in crate::native_media) offsets_ns: Vec<u64>,
    pub(in crate::native_media) source_pts_origin: i64,
    pub(in crate::native_media) last_source_pts: i64,
    pub(in crate::native_media) last_sequence: u64,
    pub(in crate::native_media) clock_domain: ClockDomainId,
    pub(in crate::native_media) kind: NativeVideoSourceKind,
    pub(in crate::native_media) end_of_stream: bool,
    pub(in crate::native_media) in_flight: Option<NativeDecodeRequest>,
    pub(in crate::native_media) available_for_stinger: bool,
    pub(in crate::native_media) pinned_for_stinger: bool,
}

/// Bounded GPU-resident video prefixes keyed by full-width input identity.
/// Textures are retained once and selected without cloning or re-uploading.
pub struct NativeSourceRegistry {
    pub(in crate::native_media) sources: BTreeMap<InputId, NativeVideoPrefix>,
    pub(in crate::native_media) dimensions: Option<(u32, u32)>,
    pub(in crate::native_media) retained_rgba16f_bytes: u64,
    pub(in crate::native_media) limits: NativeSourceLimits,
    /// Requested per-input video delays in frames (IN-022), from the project.
    pub(in crate::native_media) video_delays: BTreeMap<InputId, u32>,
    /// The show's frame rate, which turns a requested delay in frames into
    /// presentation time for decoded sources.
    pub(in crate::native_media) frame_rate: Option<FrameRate>,
    /// Each frozen input's latched presentation deadline (SW-016). Live
    /// sources stop ingesting while frozen.
    pub(in crate::native_media) frozen_deadlines: BTreeMap<InputId, ClockTime>,
}

impl NativeSourceRegistry {
    #[must_use]
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    #[must_use]
    pub const fn dimensions(&self) -> Option<(u32, u32)> {
        self.dimensions
    }

    #[must_use]
    pub const fn retained_rgba16f_bytes(&self) -> u64 {
        self.retained_rgba16f_bytes
    }

    /// The bounds this registry holds its sources to.
    #[must_use]
    pub const fn limits(&self) -> NativeSourceLimits {
        self.limits
    }

    /// Applies the project's per-input video delays (IN-022).
    ///
    /// `frame_rate` converts a delay in frames into presentation time for
    /// decoded sources; live sources hold recent pictures instead. A delay
    /// larger than the ring can retain is clamped by
    /// [`Self::effective_input_video_delay`]. A delay only affects frame
    /// selection and eviction, never decoding or upload.
    pub fn set_input_video_delays(
        &mut self,
        frame_rate: FrameRate,
        delays: impl IntoIterator<Item = (InputId, u32)>,
    ) {
        self.frame_rate = Some(frame_rate);
        self.video_delays = delays
            .into_iter()
            .filter(|(_, frames)| *frames > 0)
            .collect();
    }

    /// The delay `input` requested, in frames.
    #[must_use]
    pub fn input_video_delay(&self, input: InputId) -> u32 {
        self.video_delays.get(&input).copied().unwrap_or(0)
    }

    /// The delay `input` is actually given, in frames: the requested delay
    /// clamped to what one source ring can retain.
    #[must_use]
    pub fn effective_input_video_delay(&self, input: InputId) -> u32 {
        let maximum = self.limits.max_video_frames_per_source.get();
        self.input_video_delay(input).min(maximum.saturating_sub(1))
    }

    /// The presentation time `input` reads at `deadline`, before its delay.
    #[must_use]
    pub(in crate::native_media) fn presentation_deadline(
        &self,
        input: InputId,
        deadline: ClockTime,
    ) -> ClockTime {
        ClockTime::from_nanos(deadline.as_nanos().saturating_sub(self.delay_nanos(input)))
    }

    pub(in crate::native_media) fn delay_nanos(&self, input: InputId) -> u64 {
        let Some(frame_rate) = self.frame_rate else {
            return 0;
        };
        let frames = u64::from(self.effective_input_video_delay(input));
        let nanos = (u128::from(frames) * 1_000_000_000 * u128::from(frame_rate.denominator()))
            / u128::from(frame_rate.numerator());
        u64::try_from(nanos).unwrap_or(u64::MAX)
    }

    /// Whether `input` is frozen (SW-016).
    #[must_use]
    pub fn is_input_frozen(&self, input: InputId) -> bool {
        self.frozen_deadlines.contains_key(&input)
    }

    /// Freezes `input` at the picture it presents at `deadline`.
    pub fn freeze_input(&mut self, input: InputId, deadline: ClockTime) {
        let deadline = self.presentation_deadline(input, deadline);
        self.frozen_deadlines.insert(input, deadline);
    }

    /// Resumes `input`.
    pub fn unfreeze_input(&mut self, input: InputId) {
        self.frozen_deadlines.remove(&input);
    }

    /// The texture `input` presents while frozen (SW-016), or `None` when it
    /// is not frozen or its source has no picture at the latched deadline.
    #[must_use]
    pub fn frozen_texture(&self, input: InputId) -> Option<&NativeTexture> {
        let deadline = *self.frozen_deadlines.get(&input)?;
        self.frame_at_deadline(input, deadline)
            .map(NativeWorkingFrame::texture)
    }

    pub(in crate::native_media) fn frame_at_deadline(
        &self,
        input: InputId,
        deadline: ClockTime,
    ) -> Option<&NativeWorkingFrame> {
        let prefix = self.sources.get(&input)?;
        let delay = self.effective_input_video_delay(input);
        if let Some(frozen) = self.frozen_deadlines.get(&input).copied() {
            return prefix.frame_at_deadline(frozen, delay);
        }
        if delay == 0 {
            return prefix.frame_at_deadline(deadline, 0);
        }
        if prefix.kind == NativeVideoSourceKind::Live {
            return prefix.frame_at_deadline(deadline, delay);
        }
        // Startup holds black until the delayed instant reaches the
        // source's first picture instead of showing it early.
        if deadline.as_nanos() < self.delay_nanos(input) {
            return None;
        }
        prefix.frame_at_deadline(self.presentation_deadline(input, deadline), 0)
    }

    /// Iterates full-width source IDs in deterministic map order.
    #[must_use]
    pub fn inputs(&self) -> impl ExactSizeIterator<Item = InputId> + '_ {
        self.sources.keys().copied()
    }

    /// Returns selected source timing without exposing its texture.
    #[must_use]
    pub fn timing_at_deadline(&self, input: InputId, deadline: ClockTime) -> Option<MediaTiming> {
        self.frame_at_deadline(input, deadline)
            .map(NativeWorkingFrame::timing)
    }

    #[must_use]
    pub fn contains(&self, input: InputId) -> bool {
        self.sources.contains_key(&input)
    }

    /// Whether `input` is registered as a live source.
    #[must_use]
    pub fn is_live_source(&self, input: InputId) -> bool {
        self.sources
            .get(&input)
            .is_some_and(|prefix| prefix.kind == NativeVideoSourceKind::Live)
    }
}

impl NativeVideoPrefix {
    pub(in crate::native_media) fn frame_at_deadline(
        &self,
        deadline: ClockTime,
        live_frames_back: u32,
    ) -> Option<&NativeWorkingFrame> {
        if self.kind == NativeVideoSourceKind::Live {
            // A live source keeps its recent pictures (IN-022); the delay
            // counts back from the newest one and holds black until enough
            // pictures arrived.
            let back = usize::try_from(live_frames_back).ok()?;
            return self
                .frames
                .len()
                .checked_sub(1 + back)
                .and_then(|index| self.frames.get(index));
        }
        if !source_covers_deadline(
            self.offsets_ns.last().copied(),
            self.end_of_stream,
            deadline,
        ) {
            return None;
        }
        frame_index_at_deadline(&self.offsets_ns, deadline.as_nanos())
            .and_then(|index| self.frames.get(index))
    }

    pub(in crate::native_media) fn covers_deadline(&self, deadline: ClockTime) -> bool {
        if self.kind == NativeVideoSourceKind::Live {
            !self.frames.is_empty()
        } else {
            self.in_flight
                .is_none_or(|request| request.operation != NativeDecodeOperation::Restart)
                && self
                    .offsets_ns
                    .first()
                    .is_some_and(|first| *first <= deadline.as_nanos())
                && source_covers_deadline(
                    self.offsets_ns.last().copied(),
                    self.end_of_stream,
                    deadline,
                )
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) enum NativeDecodeOperation {
    Continue,
    Restart,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) struct NativeDecodeRequest {
    pub(in crate::native_media) input: InputId,
    pub(in crate::native_media) count: NonZeroU32,
    pub(in crate::native_media) operation: NativeDecodeOperation,
}

#[derive(Debug)]
pub(in crate::native_media) struct NativeDecodeResult {
    pub(in crate::native_media) request: NativeDecodeRequest,
    pub(in crate::native_media) window: Result<DecodedVideoWindow, fm_codec_ffmpeg::Error>,
}

pub(in crate::native_media) struct NativeDecodeWorker {
    pub(in crate::native_media) requests: Option<SyncSender<NativeDecodeRequest>>,
    pub(in crate::native_media) results: Receiver<NativeDecodeResult>,
    pub(in crate::native_media) thread: Option<thread::JoinHandle<()>>,
}

impl NativeDecodeWorker {
    pub(in crate::native_media) fn spawn(
        mut decoders: BTreeMap<InputId, LocalVideoDecoder>,
    ) -> Result<Self, NativeSourcePreflightError> {
        let capacity = decoders.len().max(1);
        let (request_sender, request_receiver) =
            mpsc::sync_channel::<NativeDecodeRequest>(capacity);
        let (result_sender, result_receiver) = mpsc::sync_channel::<NativeDecodeResult>(capacity);
        let worker = thread::Builder::new()
            .name("freemix-native-source-decode".to_owned())
            .spawn(move || {
                while let Ok(request) = request_receiver.recv() {
                    let window = decoders
                        .get_mut(&request.input)
                        .ok_or(fm_codec_ffmpeg::Error::InvalidConfig)
                        .and_then(|decoder| {
                            if request.operation == NativeDecodeOperation::Restart {
                                decoder.restart();
                            }
                            decoder.decode_up_to(request.count)
                        });
                    if result_sender
                        .send(NativeDecodeResult { request, window })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|_| NativeSourcePreflightError::WorkerUnavailable)?;
        Ok(Self {
            requests: Some(request_sender),
            results: result_receiver,
            thread: Some(worker),
        })
    }

    pub(in crate::native_media) fn disconnected_error(&mut self) -> NativeSourcePlaybackError {
        self.requests.take();
        match self.thread.take().map(thread::JoinHandle::join) {
            Some(Err(_)) => NativeSourcePlaybackError::WorkerPanicked,
            Some(Ok(())) | None => NativeSourcePlaybackError::WorkerDisconnected,
        }
    }
}

impl Drop for NativeDecodeWorker {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

/// The newest CPU frame each source of one playback decoded, captured, or
/// retained, kept for read-only consumers off the render loop (exact scene
/// previews, GX-011).
///
/// Storing never copies pixels: the CPU frame the pipeline normalized and
/// would otherwise drop moves in (the last frame of each decoded window, so
/// a decoded file is at most its source ring ahead of the frame on air; the
/// last ingested live frame; the retained frame), replacing the input's
/// previous one, so each source keeps one extra CPU frame. The lock guards
/// only a map insert or an `Arc` clone and is never held across pixel work,
/// so a reader cannot stall the output clock.
#[derive(Clone, Debug, Default)]
pub struct NativeLatestFrames {
    pub(in crate::native_media) frames: Arc<Mutex<BTreeMap<InputId, Arc<CpuVideoFrame>>>>,
}

impl NativeLatestFrames {
    pub(in crate::native_media) fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<InputId, Arc<CpuVideoFrame>>> {
        self.frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(in crate::native_media) fn store(&self, input: InputId, frame: CpuVideoFrame) {
        let frame = Arc::new(frame);
        let previous = self.lock().insert(input, frame);
        // Freed outside the lock.
        drop(previous);
    }

    pub(in crate::native_media) fn store_shared(&self, input: InputId, frame: Arc<CpuVideoFrame>) {
        let previous = self.lock().insert(input, frame);
        drop(previous);
    }

    /// The newest frame of `input`, if its source produced one.
    #[must_use]
    pub fn get(&self, input: InputId) -> Option<Arc<CpuVideoFrame>> {
        self.lock().get(&input).cloned()
    }

    /// Every source's newest frame as of now; the frames are shared, not
    /// copied, and later frames do not change the snapshot.
    #[must_use]
    pub fn snapshot(&self) -> BTreeMap<InputId, Arc<CpuVideoFrame>> {
        self.lock().clone()
    }
}

/// Bounded GPU source rings paired with one CPU-only background decode worker.
/// One frozen input's captured still (SW-016): a lossless PNG at the
/// latched picture's dimensions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CapturedStill {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

pub struct NativeSourcePlayback {
    pub(in crate::native_media) registry: NativeSourceRegistry,
    pub(in crate::native_media) worker: NativeDecodeWorker,
    pub(in crate::native_media) failed: bool,
    pub(in crate::native_media) latest: NativeLatestFrames,
    /// Decodes in flight for sources removed or replaced live, discarded
    /// when they complete.
    pub(in crate::native_media) orphaned: Vec<NativeDecodeRequest>,
}

impl NativeSourcePlayback {
    /// The shared handle to the newest CPU frame of every source of this
    /// playback (see [`NativeLatestFrames`]).
    #[must_use]
    pub fn latest_frames(&self) -> NativeLatestFrames {
        self.latest.clone()
    }

    /// Returns the immutable registry used by the existing render API.
    #[must_use]
    pub const fn registry(&self) -> &NativeSourceRegistry {
        &self.registry
    }

    /// Freezes or resumes one input (SW-016); see
    /// [`NativeSourceRegistry::freeze_input`].
    pub fn set_input_freeze(&mut self, input: InputId, frozen: bool, deadline: ClockTime) {
        if frozen {
            self.registry.freeze_input(input, deadline);
        } else {
            self.registry.unfreeze_input(input);
        }
    }

    /// Applies the project's per-input video delays (IN-022); see
    /// [`NativeSourceRegistry::set_input_video_delays`].
    pub fn set_input_video_delays(
        &mut self,
        frame_rate: FrameRate,
        delays: impl IntoIterator<Item = (InputId, u32)>,
    ) {
        self.registry.set_input_video_delays(frame_rate, delays);
    }

    /// The texture `input` presents while frozen (SW-016), if any.
    #[must_use]
    pub fn frozen_texture(&self, input: InputId) -> Option<&NativeTexture> {
        self.registry.frozen_texture(input)
    }

    /// Verifies that the current ring can continue under a lower aggregate
    /// retained-byte limit.
    ///
    /// This does not mutate playback. Callers may therefore preflight a
    /// replacement pool transactionally before applying the new limit at an
    /// idle frame boundary.
    ///
    /// # Errors
    ///
    /// Returns the retained-byte bound error when current textures already
    /// exceed `maximum`.
    pub fn validate_retained_byte_limit(
        &self,
        maximum: u64,
    ) -> Result<(), NativeSourcePlaybackError> {
        if self.registry.retained_rgba16f_bytes > maximum {
            return Err(NativeSourceError::RetainedBytesExceeded {
                required: self.registry.retained_rgba16f_bytes,
                maximum,
            }
            .into());
        }
        Ok(())
    }

    /// Applies a retained-byte limit previously accepted by
    /// [`Self::validate_retained_byte_limit`].
    pub fn set_retained_byte_limit(&mut self, maximum: u64) {
        debug_assert!(self.registry.retained_rgba16f_bytes <= maximum);
        self.registry.limits.max_retained_rgba16f_bytes = maximum;
    }

    /// Removes `input`'s source (an input removed live, IN-026), releasing
    /// its retained frames. A decode the worker still runs for it is
    /// discarded when it completes. Returns whether `input` had a source.
    pub fn remove_source(&mut self, input: InputId) -> bool {
        let Some(prefix) = self.registry.sources.remove(&input) else {
            return false;
        };
        self.orphan(input, &prefix);
        if let Some((width, height)) = self.registry.dimensions {
            let released = rgba16f_frame_bytes(input, width, height)
                .unwrap_or(0)
                .saturating_mul(u64::try_from(prefix.frames.len()).unwrap_or(u64::MAX));
            self.registry.retained_rgba16f_bytes = self
                .registry
                .retained_rgba16f_bytes
                .saturating_sub(released);
        }
        self.latest.lock().remove(&input);
        true
    }

    /// Forgets a source taken out of the registry: a decode still in flight
    /// for it completes into nothing.
    pub(in crate::native_media) fn orphan(&mut self, input: InputId, prefix: &NativeVideoPrefix) {
        if let Some(request) = prefix.in_flight {
            debug_assert_eq!(request.input, input);
            self.orphaned.push(request);
        }
    }

    /// Stops the decode worker and consumes playback into its current registry.
    #[must_use]
    pub fn into_registry(self) -> NativeSourceRegistry {
        let Self {
            registry, worker, ..
        } = self;
        drop(worker);
        registry
    }

    /// Pins one fully decoded source for clip-local Stinger playback.
    ///
    /// Pinned frames are not evicted by the global input timeline, so repeated
    /// Stinger triggers can restart from local frame zero without decode or
    /// upload work. A decoded source must have reached EOS during bounded
    /// preflight; live sources cannot provide deterministic retriggering.
    ///
    /// # Errors
    ///
    /// Returns a typed error for failed playback, a missing source, a live
    /// source, or a local video longer than the configured GPU prefix bound.
    pub fn pin_stinger_source(&mut self, input: InputId) -> Result<(), NativeSourcePlaybackError> {
        if self.failed {
            return Err(NativeSourcePlaybackError::Failed);
        }
        let maximum_frames = self.registry.limits.max_video_frames_per_source.get();
        let prefix = self
            .registry
            .sources
            .get_mut(&input)
            .ok_or(NativeSourcePlaybackError::MissingSource { input })?;
        if prefix.kind == NativeVideoSourceKind::Live {
            return Err(NativeSourcePlaybackError::StingerSourceIsLive { input });
        }
        if prefix.kind == NativeVideoSourceKind::Decoded && !prefix.end_of_stream {
            return Err(NativeSourcePlaybackError::StingerSourceNotFullyPreloaded {
                input,
                retained_frames: prefix.frames.len(),
                maximum_frames,
            });
        }
        prefix.available_for_stinger = true;
        prefix.pinned_for_stinger = true;
        Ok(())
    }

    /// Enables one source for an independently serviced clip-local Stinger
    /// ring without pinning its frames.
    ///
    /// A decoded source replays its bounded ring from frame zero; a live
    /// title source keeps presenting its newest rendered picture while the
    /// Stinger runs.
    ///
    /// # Errors
    ///
    /// Returns a typed failed-playback or missing-source error.
    pub fn enable_stinger_source(
        &mut self,
        input: InputId,
    ) -> Result<(), NativeSourcePlaybackError> {
        if self.failed {
            return Err(NativeSourcePlaybackError::Failed);
        }
        let prefix = self
            .registry
            .sources
            .get_mut(&input)
            .ok_or(NativeSourcePlaybackError::MissingSource { input })?;
        prefix.available_for_stinger = true;
        Ok(())
    }
}

#[cfg(test)]
pub(in crate::native_media) fn prefix_decode_request(
    clock_domain: ClockDomainId,
    selector: StreamSelector,
    count: NonZeroU32,
) -> DecodeRequest {
    DecodeRequest {
        clock_domain,
        video: Some(SequenceRequest { selector, count }),
        audio: None,
    }
}

pub(in crate::native_media) fn validate_source_ids<T>(
    sources: &[(InputId, T)],
    maximum: usize,
) -> Result<(), NativeSourceError> {
    if sources.len() > maximum {
        return Err(NativeSourceError::TooManySources {
            actual: sources.len(),
            maximum,
        });
    }
    let mut ids = BTreeSet::new();
    for (input, _) in sources {
        if !ids.insert(*input) {
            return Err(NativeSourceError::DuplicateSource(*input));
        }
    }
    Ok(())
}

pub(in crate::native_media) fn validate_resolved_sources(
    sources: &[NativeResolvedSource],
    adapter: Option<&Adapter>,
    maximum: usize,
) -> Result<(), NativeSourcePreflightError> {
    let ids = sources
        .iter()
        .map(|source| (source.input(), ()))
        .collect::<Vec<_>>();
    validate_source_ids(&ids, maximum)?;
    if adapter.is_none()
        && let Some(input) = sources.iter().find_map(|source| match source {
            NativeResolvedSource::LocalVideo { input, .. } => Some(*input),
            NativeResolvedSource::RetainedFrame { .. } | NativeResolvedSource::LiveFrame { .. } => {
                None
            }
        })
    {
        return Err(NativeSourcePreflightError::CodecAdapterRequired { input });
    }
    Ok(())
}

pub(in crate::native_media) fn validate_source_layouts(
    sources: &[(InputId, u32, u32, usize)],
    limits: NativeSourceLimits,
) -> Result<(Option<(u32, u32)>, u64), NativeSourceError> {
    validate_source_ids(
        &sources
            .iter()
            .map(|(input, _, _, _)| (*input, ()))
            .collect::<Vec<_>>(),
        limits.max_media_inputs,
    )?;

    let mut dimensions = None;
    let mut retained = 0_u64;
    for &(input, width, height, frame_count) in sources {
        let frame_count_is_bounded = u32::try_from(frame_count)
            .is_ok_and(|count| count <= limits.max_video_frames_per_source.get());
        if frame_count == 0 {
            return Err(NativeSourceError::InvalidTimeline { input });
        }
        if !frame_count_is_bounded {
            return Err(NativeSourceError::TooManyFrames {
                input,
                actual: frame_count,
                maximum: limits.max_video_frames_per_source.get(),
            });
        }
        if let Some((expected_width, expected_height)) = dimensions {
            if (width, height) != (expected_width, expected_height) {
                return Err(NativeSourceError::DimensionMismatch {
                    input,
                    expected_width,
                    expected_height,
                    actual_width: width,
                    actual_height: height,
                });
            }
        } else {
            dimensions = Some((width, height));
        }
        let frame_bytes = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(RGBA16_FLOAT_BYTES_PER_PIXEL))
            .ok_or(NativeSourceError::FrameByteSizeOverflow {
                input,
                width,
                height,
            })?;
        let source_bytes = frame_bytes
            .checked_mul(u64::try_from(frame_count).unwrap_or(u64::MAX))
            .ok_or(NativeSourceError::RetainedBytesExceeded {
                required: u64::MAX,
                maximum: limits.max_retained_rgba16f_bytes,
            })?;
        retained =
            retained
                .checked_add(source_bytes)
                .ok_or(NativeSourceError::RetainedBytesExceeded {
                    required: u64::MAX,
                    maximum: limits.max_retained_rgba16f_bytes,
                })?;
        if retained > limits.max_retained_rgba16f_bytes {
            return Err(NativeSourceError::RetainedBytesExceeded {
                required: retained,
                maximum: limits.max_retained_rgba16f_bytes,
            });
        }
    }
    Ok((dimensions, retained))
}

pub(in crate::native_media) fn validate_page_timing(
    input: InputId,
    frames: &[CpuVideoFrame],
    source_pts_origin: i64,
    previous_pts: Option<i64>,
    expected_sequence: u64,
    clock_domain: ClockDomainId,
) -> Result<(Vec<u64>, i64, u64), NativeSourceError> {
    let timestamps = frames
        .iter()
        .map(|frame| frame.timing().presentation_timestamp().as_nanos())
        .collect::<Vec<_>>();
    let sequences = frames
        .iter()
        .map(|frame| frame.timing().sequence().get())
        .collect::<Vec<_>>();
    if frames
        .iter()
        .any(|frame| frame.timing().clock_domain() != clock_domain)
    {
        return Err(NativeSourceError::InvalidTimeline { input });
    }
    validate_timing_values(
        input,
        &timestamps,
        &sequences,
        source_pts_origin,
        previous_pts,
        expected_sequence,
    )
}

pub(in crate::native_media) fn validate_retained_frame_timing(
    input: InputId,
    frame: &CpuVideoFrame,
    clock_domain: ClockDomainId,
) -> Result<(Vec<u64>, i64, u64), NativeSourceError> {
    let timing = frame.timing();
    if timing.duration().as_nanos() == 0 {
        return Err(NativeSourceError::InvalidTimeline { input });
    }
    let source_pts_origin = timing.presentation_timestamp().as_nanos();
    validate_page_timing(
        input,
        std::slice::from_ref(frame),
        source_pts_origin,
        None,
        0,
        clock_domain,
    )
}

pub(in crate::native_media) fn validate_live_seed_timing(
    input: InputId,
    frame: &CpuVideoFrame,
) -> Result<(Vec<u64>, i64, u64, ClockDomainId), NativeSourceError> {
    let timing = frame.timing();
    if timing.duration().as_nanos() == 0 {
        return Err(NativeSourceError::InvalidTimeline { input });
    }
    Ok((
        vec![0],
        timing.presentation_timestamp().as_nanos(),
        timing.sequence().get(),
        timing.clock_domain(),
    ))
}

pub(in crate::native_media) fn validate_live_update_timing(
    input: InputId,
    frame: &CpuVideoFrame,
    previous_pts: i64,
    previous_sequence: u64,
    clock_domain: ClockDomainId,
) -> Result<(), NativeSourceError> {
    let timing = frame.timing();
    if timing.duration().as_nanos() == 0
        || timing.clock_domain() != clock_domain
        || timing.presentation_timestamp().as_nanos() <= previous_pts
        || timing.sequence().get() <= previous_sequence
    {
        return Err(NativeSourceError::InvalidTimeline { input });
    }
    Ok(())
}

pub(in crate::native_media) fn validate_timing_values(
    input: InputId,
    timestamps: &[i64],
    sequences: &[u64],
    source_pts_origin: i64,
    mut previous_pts: Option<i64>,
    mut expected_sequence: u64,
) -> Result<(Vec<u64>, i64, u64), NativeSourceError> {
    if timestamps.is_empty() || timestamps.len() != sequences.len() {
        return Err(NativeSourceError::InvalidTimeline { input });
    }
    let mut offsets = Vec::with_capacity(timestamps.len());
    for (index, (&pts, &sequence)) in timestamps.iter().zip(sequences).enumerate() {
        if previous_pts.is_some_and(|previous| pts <= previous) || sequence != expected_sequence {
            return Err(NativeSourceError::InvalidTimeline { input });
        }
        offsets.push(
            u64::try_from(i128::from(pts) - i128::from(source_pts_origin))
                .map_err(|_| NativeSourceError::InvalidTimeline { input })?,
        );
        previous_pts = Some(pts);
        if index + 1 < sequences.len() {
            expected_sequence = expected_sequence
                .checked_add(1)
                .ok_or(NativeSourceError::InvalidTimeline { input })?;
        }
    }
    let Some(last_pts) = previous_pts else {
        return Err(NativeSourceError::InvalidTimeline { input });
    };
    let Some(&last_sequence) = sequences.last() else {
        return Err(NativeSourceError::InvalidTimeline { input });
    };
    Ok((offsets, last_pts, last_sequence))
}

#[cfg(test)]
pub(in crate::native_media) fn rebased_offsets(
    input: InputId,
    timestamps: &[i64],
) -> Result<Vec<u64>, NativeSourceError> {
    let first = *timestamps
        .first()
        .ok_or(NativeSourceError::InvalidTimeline { input })?;
    let mut previous = None;
    timestamps
        .iter()
        .map(|&pts| {
            if previous.is_some_and(|previous| pts <= previous) {
                return Err(NativeSourceError::InvalidTimeline { input });
            }
            previous = Some(pts);
            u64::try_from(i128::from(pts) - i128::from(first))
                .map_err(|_| NativeSourceError::InvalidTimeline { input })
        })
        .collect()
}

pub(in crate::native_media) fn frame_index_at_deadline(
    offsets_ns: &[u64],
    deadline_ns: u64,
) -> Option<usize> {
    offsets_ns
        .partition_point(|offset| *offset <= deadline_ns)
        .checked_sub(1)
}

pub(in crate::native_media) fn floor_anchor_eviction_count(
    offsets_ns: &[u64],
    deadline: ClockTime,
) -> usize {
    frame_index_at_deadline(offsets_ns, deadline.as_nanos()).unwrap_or_default()
}

pub(in crate::native_media) fn source_eviction_count(
    offsets_ns: &[u64],
    pinned_for_stinger: bool,
    deadline: ClockTime,
) -> usize {
    if pinned_for_stinger {
        0
    } else {
        floor_anchor_eviction_count(offsets_ns, deadline)
    }
}

pub(in crate::native_media) fn source_covers_deadline(
    latest_offset_ns: Option<u64>,
    end_of_stream: bool,
    deadline: ClockTime,
) -> bool {
    end_of_stream || latest_offset_ns.is_some_and(|latest| latest >= deadline.as_nanos())
}

pub(in crate::native_media) fn refill_page_size(
    retained_frames: usize,
    in_flight: bool,
    end_of_stream: bool,
    maximum_frames: u32,
    budget_frames: u64,
) -> Option<NonZeroU32> {
    if in_flight
        || end_of_stream
        || retained_frames > SOURCE_REFILL_LOW_WATERMARK
        || retained_frames >= usize::try_from(maximum_frames).unwrap_or(usize::MAX)
    {
        return None;
    }
    let available_ring = u64::from(maximum_frames)
        .saturating_sub(u64::try_from(retained_frames).unwrap_or(u64::MAX));
    let count = available_ring
        .min(u64::from(SOURCE_REFILL_MAX_PAGE))
        .min(budget_frames);
    u32::try_from(count).ok().and_then(NonZeroU32::new)
}

pub(in crate::native_media) fn rgba16f_frame_bytes(
    input: InputId,
    width: u32,
    height: u32,
) -> Result<u64, NativeSourceError> {
    u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(RGBA16_FLOAT_BYTES_PER_PIXEL))
        .ok_or(NativeSourceError::FrameByteSizeOverflow {
            input,
            width,
            height,
        })
}

pub(in crate::native_media) fn registry_frame(
    registry: &NativeSourceRegistry,
    input: InputId,
    deadline: ClockTime,
) -> Result<&NativeWorkingFrame, NativeSourceRenderError> {
    registered_source(&registry.sources, input)?;
    let frame = registry
        .frame_at_deadline(input, deadline)
        .ok_or(NativeSourceRenderError::MissingSource { input })?;
    if let Some((expected_width, expected_height)) = registry.dimensions {
        let actual_width = frame.texture().width();
        let actual_height = frame.texture().height();
        if (actual_width, actual_height) != (expected_width, expected_height) {
            return Err(NativeSourceRenderError::DimensionMismatch {
                input,
                expected_width,
                expected_height,
                actual_width,
                actual_height,
            });
        }
    }
    Ok(frame)
}

pub(in crate::native_media) fn stinger_frame_deadline(
    frame_rate: FrameRate,
    frame_index: u32,
) -> Result<ClockTime, NativeSourceRenderError> {
    let interval_end = FrameCadence::new(frame_rate, ClockTime::ZERO)
        .time_of_frame(u64::from(frame_index) + 1)
        .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
    interval_end
        .as_nanos()
        .checked_sub(1)
        .map(ClockTime::from_nanos)
        .ok_or(NativeSourceRenderError::ResourceBounds)
}

pub(in crate::native_media) fn registry_stinger_frame(
    registry: &NativeSourceRegistry,
    input: InputId,
    frame_rate: FrameRate,
    frame_index: u32,
) -> Result<&NativeWorkingFrame, NativeSourceRenderError> {
    let prefix = registered_source(&registry.sources, input)?;
    if prefix.kind != NativeVideoSourceKind::Retained && !prefix.available_for_stinger {
        return Err(NativeSourceRenderError::StingerSourceNotPreloaded { input });
    }
    let deadline = stinger_frame_deadline(frame_rate, frame_index)?;
    let frame = prefix
        .frame_at_deadline(deadline, 0)
        .ok_or(NativeSourceRenderError::MissingSource { input })?;
    if let Some((expected_width, expected_height)) = registry.dimensions {
        let actual_width = frame.texture().width();
        let actual_height = frame.texture().height();
        if (actual_width, actual_height) != (expected_width, expected_height) {
            return Err(NativeSourceRenderError::DimensionMismatch {
                input,
                expected_width,
                expected_height,
                actual_width,
                actual_height,
            });
        }
    }
    Ok(frame)
}

pub(in crate::native_media) fn registered_source<T>(
    sources: &BTreeMap<InputId, T>,
    input: InputId,
) -> Result<&T, NativeSourceRenderError> {
    sources
        .get(&input)
        .ok_or(NativeSourceRenderError::MissingSource { input })
}

/// The texture of leaf `input` at `deadline`: its graded frame when it has an
/// input grade, otherwise the registry frame.
pub(in crate::native_media) fn leaf_texture<'a>(
    registry: &'a NativeSourceRegistry,
    graded: &'a BTreeMap<InputId, NativeTexture>,
    input: InputId,
    deadline: ClockTime,
) -> Result<&'a NativeTexture, NativeSourceRenderError> {
    // A frozen leaf keeps selecting its latched frame through the normal
    // grade path, so the hold includes the input's grade.
    if registry.is_input_frozen(input) {
        return Ok(registry_frame(registry, input, deadline)?.texture());
    }
    match graded.get(&input) {
        Some(texture) => Ok(texture),
        None => Ok(registry_frame(registry, input, deadline)?.texture()),
    }
}

pub(in crate::native_media) fn project_texture<'a>(
    registry: &'a NativeSourceRegistry,
    graded: &'a BTreeMap<InputId, NativeTexture>,
    project: &NativeProjectPlan,
    scene_outputs: &'a BTreeMap<SceneId, (SourceId, NativeTexture)>,
    feeds: NativeFeedFrames<'a>,
    input: InputId,
    deadline: ClockTime,
) -> Result<&'a NativeTexture, NativeSourceRenderError> {
    if let Some(texture) = graded.get(&input) {
        return Ok(texture);
    }
    if let Some(feed) = project.feed(input) {
        if let Some(texture) = graded.get(&input) {
            return Ok(texture);
        }
        if let Some(texture) = feeds.get(feed) {
            return Ok(texture);
        }
    }
    match project.video_route(input) {
        Some(NativeVideoRoute::Leaf(leaf)) => leaf_texture(registry, graded, leaf, deadline),
        // A graded Scene input shows its scene with its grade.
        Some(NativeVideoRoute::Scene(scene)) => graded
            .get(&input)
            .or_else(|| scene_outputs.get(&scene).map(|(_, texture)| texture))
            .ok_or(NativeSourceRenderError::MissingSource { input }),
        None => Err(NativeSourceRenderError::MissingSource { input }),
    }
}

/// One slide a slideshow source composes (IN-009): an uploaded picture,
/// the part of it shown as `[x, y, width, height]` fractions (Ken Burns),
/// its opacity, the horizontal destination offset as a fraction of the
/// frame (a slide transition), and the fraction of the cropped width visible
/// from its left edge (a wipe).
pub struct NativeSlideLayer<'a> {
    pub frame: &'a NativeWorkingFrame,
    pub crop: [f64; 4],
    pub opacity: u8,
    pub offset_fraction: f64,
    pub visible: f64,
}

/// The pixel crop `fractions` select of a `width`x`height` picture, at least
/// one pixel and within it.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub(in crate::native_media) fn slide_crop(
    fractions: [f64; 4],
    width: u32,
    height: u32,
) -> fm_compositor::CropRect {
    let [x, y, crop_width, crop_height] = fractions;
    let pixels =
        |fraction: f64, extent: u32| (fraction.clamp(0.0, 1.0) * f64::from(extent)).round() as u32;
    let left = pixels(x, width).min(width.saturating_sub(1));
    let top = pixels(y, height).min(height.saturating_sub(1));
    let crop_width = pixels(crop_width, width).clamp(1, width - left);
    let crop_height = pixels(crop_height, height).clamp(1, height - top);
    fm_compositor::CropRect::new(left, top, crop_width, crop_height)
}

impl NativeMediaRuntime {
    /// Synchronously decodes a bounded local file, then asynchronously uploads
    /// and normalizes every decoded video frame on this runtime's GPU context.
    /// Decoded audio blocks are preserved unchanged.
    ///
    /// The adapter's subprocess decode is blocking and this method belongs on
    /// a worker thread. Only the subsequent GPU normalization is asynchronous.
    ///
    /// # Errors
    ///
    /// Returns a typed `FFmpeg` or native color/GPU failure. Error messages do
    /// not include the input path.
    pub async fn preroll_local_blocking(
        &self,
        adapter: &Adapter,
        path: impl AsRef<Path>,
        request: DecodeRequest,
    ) -> Result<NativeMediaPreroll, NativeMediaError> {
        let decoded = adapter.decode_local(path, request)?;
        let mut video = Vec::with_capacity(decoded.video.len());
        for frame in &decoded.video {
            video.push(self.normalizer.normalize(&self.context, frame).await?);
        }
        Ok(NativeMediaPreroll {
            video,
            audio: decoded.audio,
        })
    }

    /// Preflights resolved local media into atomic bounded GPU prefixes.
    ///
    /// Each `(InputId, PathBuf)` must already have been resolved by the project
    /// store (or another policy-owning resolver). The same `FFmpeg` adapter is
    /// reused to decode up to the configured number of leading selected video
    /// frames and no audio from each source. All ID, timeline, dimension, and
    /// retained RGBA16F-byte checks finish before any upload; every accepted
    /// frame is then normalized/uploaded once.
    /// Rendering the returned registry performs no decode or source upload.
    ///
    /// `FFmpeg` and ffprobe subprocess work is blocking. Call this method from a
    /// blocking worker even though GPU normalization makes the method async.
    /// The registry is returned only after every source succeeds; failed work
    /// and any temporary GPU textures are dropped without exposing a partial
    /// registry.
    ///
    /// # Errors
    ///
    /// Returns a typed, path-free source-bound, decode-contract, decode, or
    /// normalization failure.
    pub async fn preflight_resolved_sources_local_blocking(
        &self,
        adapter: &Adapter,
        sources: impl IntoIterator<Item = (InputId, PathBuf)>,
        clock_domain: ClockDomainId,
        selector: StreamSelector,
        limits: NativeSourceLimits,
    ) -> Result<NativeSourceRegistry, NativeSourcePreflightError> {
        self.preflight_resolved_source_playback_local_blocking(
            adapter,
            sources,
            clock_domain,
            selector,
            limits,
        )
        .await
        .map(NativeSourcePlayback::into_registry)
    }

    /// Preflights bounded source rings and retains their sequential cursors in
    /// one background CPU decode worker.
    ///
    /// All initial decode contracts, timelines, dimensions, and retained-byte
    /// charges are validated before any GPU upload. GPU normalization remains
    /// on this runtime and is committed only after a complete source batch has
    /// normalized. Retained-byte accounting covers committed RGBA16F ring
    /// textures; temporary CPU pages and normalization staging are not retained
    /// and are dropped if the batch cannot be committed.
    ///
    /// # Errors
    ///
    /// Returns a typed, path-free source-bound preflight or worker-start
    /// failure.
    pub async fn preflight_resolved_source_playback_local_blocking(
        &self,
        adapter: &Adapter,
        sources: impl IntoIterator<Item = (InputId, PathBuf)>,
        clock_domain: ClockDomainId,
        selector: StreamSelector,
        limits: NativeSourceLimits,
    ) -> Result<NativeSourcePlayback, NativeSourcePreflightError> {
        self.preflight_resolved_source_playback_mixed_local_blocking(
            Some(adapter),
            sources
                .into_iter()
                .map(|(input, path)| NativeResolvedSource::LocalVideo { input, path }),
            clock_domain,
            selector,
            limits,
        )
        .await
    }

    /// Preflights a mix of resolved local videos and retained CPU frames into
    /// bounded source rings.
    ///
    /// Local videos preserve their sequential decode cursors for worker refill.
    /// Each retained frame is rebased to offset zero and retained as an EOS
    /// source without a decoder cursor. All source IDs, initial timelines,
    /// dimensions, and retained RGBA16F charges are validated before any GPU
    /// upload. An adapter is required only when at least one local video exists.
    ///
    /// # Errors
    ///
    /// Returns a typed, path-free source-bound preflight or worker-start
    /// failure.
    #[allow(clippy::too_many_lines)]
    pub async fn preflight_resolved_source_playback_mixed_local_blocking(
        &self,
        adapter: Option<&Adapter>,
        sources: impl IntoIterator<Item = NativeResolvedSource>,
        clock_domain: ClockDomainId,
        selector: StreamSelector,
        limits: NativeSourceLimits,
    ) -> Result<NativeSourcePlayback, NativeSourcePreflightError> {
        let sources = sources.into_iter().collect::<Vec<_>>();
        validate_resolved_sources(&sources, adapter, limits.max_media_inputs)?;

        let mut decoded_sources = Vec::with_capacity(sources.len());
        let mut decoders = BTreeMap::new();
        for source in sources {
            match source {
                NativeResolvedSource::LocalVideo { input, path } => {
                    let adapter = adapter
                        .ok_or(NativeSourcePreflightError::CodecAdapterRequired { input })?;
                    let mut decoder = adapter
                        .open_local_video(path, clock_domain, selector)
                        .map_err(|error| NativeSourcePreflightError::Decode { input, error })?;
                    let initial_window =
                        decoder
                            .decode_up_to(limits.max_video_frames_per_source)
                            .map_err(|error| NativeSourcePreflightError::Decode { input, error })?;
                    let video_frames = initial_window.frames.len();
                    let frame_count_is_bounded = u32::try_from(video_frames)
                        .is_ok_and(|count| count <= limits.max_video_frames_per_source.get());
                    if video_frames == 0
                        || !frame_count_is_bounded
                        || (!initial_window.end_of_stream
                            && video_frames
                                != usize::try_from(limits.max_video_frames_per_source.get())
                                    .unwrap_or(usize::MAX))
                    {
                        return Err(NativeSourcePreflightError::DecodeContract {
                            input,
                            video_frames,
                            audio_blocks: 0,
                        });
                    }
                    let source_pts_origin = initial_window.frames[0]
                        .timing()
                        .presentation_timestamp()
                        .as_nanos();
                    let (offsets_ns, last_source_pts, last_sequence) = validate_page_timing(
                        input,
                        &initial_window.frames,
                        source_pts_origin,
                        None,
                        0,
                        clock_domain,
                    )?;
                    decoded_sources.push((
                        input,
                        initial_window.frames,
                        offsets_ns,
                        source_pts_origin,
                        last_source_pts,
                        last_sequence,
                        initial_window.end_of_stream,
                        clock_domain,
                        NativeVideoSourceKind::Decoded,
                    ));
                    decoders.insert(input, decoder);
                }
                NativeResolvedSource::RetainedFrame { input, frame } => {
                    let source_pts_origin = frame.timing().presentation_timestamp().as_nanos();
                    let (offsets_ns, last_source_pts, last_sequence) =
                        validate_retained_frame_timing(input, &frame, clock_domain)?;
                    decoded_sources.push((
                        input,
                        vec![frame],
                        offsets_ns,
                        source_pts_origin,
                        last_source_pts,
                        last_sequence,
                        true,
                        clock_domain,
                        NativeVideoSourceKind::Retained,
                    ));
                }
                NativeResolvedSource::LiveFrame { input, frame } => {
                    let (offsets_ns, last_source_pts, last_sequence, source_clock_domain) =
                        validate_live_seed_timing(input, &frame)?;
                    decoded_sources.push((
                        input,
                        vec![frame],
                        offsets_ns,
                        last_source_pts,
                        last_source_pts,
                        last_sequence,
                        false,
                        source_clock_domain,
                        NativeVideoSourceKind::Live,
                    ));
                }
            }
        }

        let mut layouts = Vec::with_capacity(decoded_sources.len());
        for (input, frames, ..) in &decoded_sources {
            let dimensions = frames
                .first()
                .ok_or(NativeSourceError::InvalidTimeline { input: *input })?
                .payload()
                .dimensions();
            for frame in &frames[1..] {
                let actual = frame.payload().dimensions();
                if actual != dimensions {
                    return Err(NativeSourceError::DimensionMismatch {
                        input: *input,
                        expected_width: dimensions.width(),
                        expected_height: dimensions.height(),
                        actual_width: actual.width(),
                        actual_height: actual.height(),
                    }
                    .into());
                }
            }
            layouts.push((
                *input,
                dimensions.width(),
                dimensions.height(),
                frames.len(),
            ));
        }
        let (dimensions, retained_rgba16f_bytes) = validate_source_layouts(&layouts, limits)?;

        let mut registry = BTreeMap::new();
        let latest = NativeLatestFrames::default();
        for (
            input,
            mut frames,
            offsets_ns,
            source_pts_origin,
            last_source_pts,
            last_sequence,
            end_of_stream,
            source_clock_domain,
            kind,
        ) in decoded_sources
        {
            let mut normalized_frames = Vec::with_capacity(frames.len());
            for frame in &frames {
                normalized_frames.push(
                    self.normalizer
                        .normalize(&self.context, frame)
                        .await
                        .map_err(|error| NativeSourcePreflightError::Normalize { input, error })?,
                );
            }
            if let Some(newest) = frames.pop() {
                latest.store(input, newest);
            }
            registry.insert(
                input,
                NativeVideoPrefix {
                    frames: normalized_frames,
                    offsets_ns,
                    source_pts_origin,
                    last_source_pts,
                    last_sequence,
                    clock_domain: source_clock_domain,
                    kind,
                    end_of_stream,
                    in_flight: None,
                    available_for_stinger: false,
                    pinned_for_stinger: false,
                },
            );
        }
        let worker = NativeDecodeWorker::spawn(decoders)?;
        Ok(NativeSourcePlayback {
            registry: NativeSourceRegistry {
                sources: registry,
                dimensions,
                retained_rgba16f_bytes,
                limits,
                video_delays: BTreeMap::new(),
                frame_rate: None,
                frozen_deadlines: BTreeMap::new(),
            },
            worker,
            failed: false,
            latest,
            orphaned: Vec::new(),
        })
    }

    /// Synchronous daemon wrapper for bounded source-prefix preflight.
    ///
    /// # Errors
    ///
    /// Returns a typed, path-free source-bound, decode-contract, decode, or
    /// normalization failure.
    pub fn preflight_resolved_sources_blocking(
        &self,
        adapter: &Adapter,
        sources: impl IntoIterator<Item = (InputId, PathBuf)>,
        clock_domain: ClockDomainId,
        selector: StreamSelector,
        limits: NativeSourceLimits,
    ) -> Result<NativeSourceRegistry, NativeSourcePreflightError> {
        block_on(self.preflight_resolved_sources_local_blocking(
            adapter,
            sources,
            clock_domain,
            selector,
            limits,
        ))
    }

    /// Synchronous daemon wrapper for bounded source-playback preflight.
    ///
    /// # Errors
    ///
    /// Returns a typed, path-free source-bound preflight or worker-start
    /// failure.
    pub fn preflight_resolved_source_playback_blocking(
        &self,
        adapter: &Adapter,
        sources: impl IntoIterator<Item = (InputId, PathBuf)>,
        clock_domain: ClockDomainId,
        selector: StreamSelector,
        limits: NativeSourceLimits,
    ) -> Result<NativeSourcePlayback, NativeSourcePreflightError> {
        block_on(self.preflight_resolved_source_playback_local_blocking(
            adapter,
            sources,
            clock_domain,
            selector,
            limits,
        ))
    }

    /// Synchronous wrapper for mixed retained-frame/local-video preflight.
    ///
    /// # Errors
    ///
    /// Returns a typed, path-free source-bound preflight or worker-start
    /// failure.
    pub fn preflight_resolved_source_playback_mixed_blocking(
        &self,
        adapter: Option<&Adapter>,
        sources: impl IntoIterator<Item = NativeResolvedSource>,
        clock_domain: ClockDomainId,
        selector: StreamSelector,
        limits: NativeSourceLimits,
    ) -> Result<NativeSourcePlayback, NativeSourcePreflightError> {
        block_on(
            self.preflight_resolved_source_playback_mixed_local_blocking(
                adapter,
                sources,
                clock_domain,
                selector,
                limits,
            ),
        )
    }

    /// Drains completed CPU decode pages without waiting, normalizes complete
    /// pages on this runtime, evicts frames before each source's floor anchor,
    /// and schedules bounded low-watermark refill.
    ///
    /// The returned value is `true` only when every source is at EOS or has a
    /// latest rebased PTS at or beyond `deadline`. A non-EOS source is never
    /// considered safe merely because it has a last retained frame.
    ///
    /// # Errors
    ///
    /// Returns a typed, fatal source contract, decode, normalization, or worker
    /// failure. Playback remains failed after the first error.
    pub async fn service_source_playback(
        &self,
        playback: &mut NativeSourcePlayback,
        deadline: ClockTime,
    ) -> Result<bool, NativeSourcePlaybackError> {
        if playback.failed {
            return Err(NativeSourcePlaybackError::Failed);
        }
        let result = self
            .service_source_playback_inner(playback, deadline, None)
            .await;
        if result.is_err() {
            playback.failed = true;
        }
        result
    }

    /// Services one source against an independent clip-local deadline.
    ///
    /// # Errors
    ///
    /// Returns a typed failed-playback, missing-source, decode, normalization,
    /// worker, timeline, or resource-bound failure.
    pub async fn service_source_playback_for_input(
        &self,
        playback: &mut NativeSourcePlayback,
        input: InputId,
        deadline: ClockTime,
    ) -> Result<bool, NativeSourcePlaybackError> {
        if playback.failed {
            return Err(NativeSourcePlaybackError::Failed);
        }
        if !playback
            .registry
            .sources
            .get(&input)
            .is_some_and(|prefix| prefix.available_for_stinger)
        {
            return Err(NativeSourcePlaybackError::MissingSource { input });
        }
        let result = self
            .service_source_playback_inner(playback, deadline, Some(input))
            .await;
        if result.is_err() {
            playback.failed = true;
        }
        result
    }

    /// Replaces the retained GPU frame for one live CPU source.
    ///
    /// Source timing is preserved exactly. Updates must retain the source clock
    /// and advance both PTS and sequence, though queue-induced sequence gaps are
    /// accepted. The operation keeps one frame and therefore does not grow the
    /// registry's retained-byte charge.
    ///
    /// # Errors
    ///
    /// Returns a typed source-kind, timeline, dimension, normalization, or
    /// previously-failed playback error. Playback remains failed after an error.
    pub async fn ingest_live_video_frame(
        &self,
        playback: &mut NativeSourcePlayback,
        input: InputId,
        frame: CpuVideoFrame,
    ) -> Result<(), NativeSourcePlaybackError> {
        if playback.failed {
            return Err(NativeSourcePlaybackError::Failed);
        }
        let result = self
            .ingest_live_video_frame_inner(playback, input, frame)
            .await;
        if result.is_err() {
            playback.failed = true;
        }
        result
    }

    pub(in crate::native_media) async fn ingest_live_video_frame_inner(
        &self,
        playback: &mut NativeSourcePlayback,
        input: InputId,
        frame: CpuVideoFrame,
    ) -> Result<(), NativeSourcePlaybackError> {
        let prefix = playback
            .registry
            .sources
            .get(&input)
            .ok_or(NativeSourcePlaybackError::SourceNotLive { input })?;
        if prefix.kind != NativeVideoSourceKind::Live {
            return Err(NativeSourcePlaybackError::SourceNotLive { input });
        }
        if playback.registry.is_input_frozen(input) {
            return Ok(());
        }
        validate_live_update_timing(
            input,
            &frame,
            prefix.last_source_pts,
            prefix.last_sequence,
            prefix.clock_domain,
        )?;
        let (expected_width, expected_height) = playback
            .registry
            .dimensions
            .ok_or(NativeSourceError::InvalidTimeline { input })?;
        let dimensions = frame.payload().dimensions();
        if (dimensions.width(), dimensions.height()) != (expected_width, expected_height) {
            return Err(NativeSourceError::DimensionMismatch {
                input,
                expected_width,
                expected_height,
                actual_width: dimensions.width(),
                actual_height: dimensions.height(),
            }
            .into());
        }
        let timing = frame.timing();
        let normalized = self
            .normalizer
            .normalize(&self.context, &frame)
            .await
            .map_err(|error| NativeSourcePlaybackError::Normalize { input, error })?;
        let frame_bytes = rgba16f_frame_bytes(input, expected_width, expected_height)?;
        let maximum_frames =
            usize::try_from(playback.registry.limits.max_video_frames_per_source.get())
                .unwrap_or(usize::MAX);
        let maximum_bytes = playback.registry.limits.max_retained_rgba16f_bytes;
        let retained_before = playback.registry.retained_rgba16f_bytes;
        // Only a delayed live source needs history; an undelayed one holds
        // just its newest picture, as before.
        let history_frames = usize::try_from(playback.registry.effective_input_video_delay(input))
            .unwrap_or(0)
            .saturating_add(1)
            .min(maximum_frames);
        let prefix = playback
            .registry
            .sources
            .get_mut(&input)
            .ok_or(NativeSourcePlaybackError::SourceNotLive { input })?;
        // A live source retains recent pictures so a delayed presentation
        // can count back from the newest one (IN-022). Both the source's ring
        // and the registry's retained bytes bound the history; the newest
        // picture always stays.
        let mut remove = prefix
            .frames
            .len()
            .saturating_add(1)
            .saturating_sub(history_frames);
        let retained = retained_before.saturating_add(frame_bytes);
        if retained > maximum_bytes {
            let byte_remove = usize::try_from(
                retained
                    .saturating_sub(maximum_bytes)
                    .div_ceil(frame_bytes.max(1)),
            )
            .unwrap_or(usize::MAX);
            remove = remove.max(byte_remove).min(prefix.frames.len());
        }
        let retained_after = retained
            .saturating_sub(frame_bytes.saturating_mul(u64::try_from(remove).unwrap_or(u64::MAX)));
        if retained_after > maximum_bytes {
            return Err(NativeSourceError::RetainedBytesExceeded {
                required: frame_bytes,
                maximum: maximum_bytes,
            }
            .into());
        }
        prefix.frames.drain(..remove);
        prefix.frames.push(normalized);
        prefix.offsets_ns.drain(..remove);
        prefix.offsets_ns.push(0);
        prefix.last_source_pts = timing.presentation_timestamp().as_nanos();
        prefix.last_sequence = timing.sequence().get();
        playback.registry.retained_rgba16f_bytes = retained_after;
        playback.latest.store(input, frame);
        Ok(())
    }

    /// Synchronous daemon wrapper for [`Self::ingest_live_video_frame`].
    ///
    /// # Errors
    ///
    /// Returns the same typed failures as the asynchronous operation.
    pub fn ingest_live_video_frame_blocking(
        &self,
        playback: &mut NativeSourcePlayback,
        input: InputId,
        frame: CpuVideoFrame,
    ) -> Result<(), NativeSourcePlaybackError> {
        block_on(self.ingest_live_video_frame(playback, input, frame))
    }

    /// Uploads one decoded still picture (a slide) to the GPU, once, as a
    /// working frame (IN-009).
    ///
    /// # Errors
    ///
    /// Returns the typed import failure.
    pub fn upload_still_blocking(
        &self,
        frame: &CpuVideoFrame,
    ) -> Result<NativeWorkingFrame, NativeImportError> {
        block_on(self.normalizer.normalize(&self.context, frame))
    }

    /// Composes a slideshow's `layers` (bottom first) on the GPU over
    /// transparency and makes the result live source `input`'s picture, with
    /// no CPU upload (IN-009). `picture`, when given, becomes the source's
    /// newest CPU frame (the incoming slide, which thumbnails show).
    ///
    /// # Errors
    ///
    /// Returns a typed missing-source, bound, or compositor failure.
    pub fn present_slides_blocking(
        &self,
        playback: &mut NativeSourcePlayback,
        input: InputId,
        layers: &[NativeSlideLayer<'_>],
        picture: Option<Arc<CpuVideoFrame>>,
    ) -> Result<(), NativeSourceRenderError> {
        block_on(self.present_slides(playback, input, layers, picture))
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // fitted slide sizes are positive and bounded
    pub(in crate::native_media) async fn present_slides(
        &self,
        playback: &mut NativeSourcePlayback,
        input: InputId,
        layers: &[NativeSlideLayer<'_>],
        picture: Option<Arc<CpuVideoFrame>>,
    ) -> Result<(), NativeSourceRenderError> {
        let (width, height) = playback
            .registry
            .dimensions
            .ok_or(NativeSourceRenderError::MissingSource { input })?;
        let mut scene = CompositorScene::new(width, height, CompositorRgba8::new(0, 0, 0, 0))
            .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let full_frame = Transform::new(0, 0, width, height, CompositorRotation::Deg0);
        let mut sources = Vec::with_capacity(layers.len());
        for (index, layer) in layers.iter().enumerate() {
            if layer.visible <= 0.0 {
                continue;
            }
            let source = SourceId::new(
                u64::try_from(index + 1).map_err(|_| NativeSourceRenderError::ResourceBounds)?,
            );
            let z = i32::try_from(index).map_err(|_| NativeSourceRenderError::ResourceBounds)?;
            let texture = layer.frame.texture();
            let visible = layer.visible.clamp(0.0, 1.0);
            let mut fractions = layer.crop;
            fractions[2] *= visible;
            let crop = slide_crop(fractions, texture.width(), texture.height());
            let layer_width = (f64::from(width) * visible).round() as u32;
            let offset = (layer.offset_fraction * f64::from(width)).round() as i32;
            let transform = if (visible - 1.0).abs() < f64::EPSILON && offset == 0 {
                full_frame
            } else {
                Transform::new(
                    offset,
                    0,
                    layer_width.max(1),
                    height,
                    CompositorRotation::Deg0,
                )
            };
            scene.push_layer(
                SourceLayer::new(source, z, transform)
                    .with_crop(crop)
                    .with_opacity(layer.opacity),
            );
            sources.push(NativeSourceFrame::new(source, texture));
        }
        let (composition, _) = compile_scene(&scene, OutputTarget::Program)
            .map_err(|_| NativeSourceRenderError::ResourceBounds)?;
        let texture = self
            .composition_renderer
            .render(&self.context, &composition, &sources)
            .await
            .map_err(NativeSourceRenderError::SceneCompositor)?;
        let prefix = playback
            .registry
            .sources
            .get_mut(&input)
            .ok_or(NativeSourceRenderError::MissingSource { input })?;
        if prefix.kind != NativeVideoSourceKind::Live {
            return Err(NativeSourceRenderError::MissingSource { input });
        }
        let retained_history = prefix.frames.len().saturating_sub(1);
        let frame = prefix
            .frames
            .last()
            .ok_or(NativeSourceRenderError::MissingSource { input })?
            .with_texture(texture);
        prefix.frames.clear();
        prefix.frames.push(frame);
        if retained_history > 0 {
            // The composed picture replaces the source's live history, so
            // its dropped textures release their retained-byte charge.
            let dropped = rgba16f_frame_bytes(input, width, height)
                .map_err(|_| NativeSourceRenderError::ResourceBounds)?
                .saturating_mul(u64::try_from(retained_history).unwrap_or(u64::MAX));
            playback.registry.retained_rgba16f_bytes = playback
                .registry
                .retained_rgba16f_bytes
                .saturating_sub(dropped);
        }
        if let Some(picture) = picture {
            playback.latest.store_shared(input, picture);
        }
        Ok(())
    }

    /// Registers `input` as a new live source seeded with `frame`, or
    /// replaces its current source with one (a live input catalogue change,
    /// IN-026). The seed is normalized here, once; later pictures arrive
    /// through [`Self::ingest_live_video_frame`].
    ///
    /// The source bounds hold exactly as at startup: at most
    /// [`NativeSourceLimits::max_media_inputs`] sources, every source at the
    /// registry's dimensions (the first source of an empty registry sets
    /// them), and the retained-byte charge within its limit. A refused seed
    /// leaves playback unchanged and usable.
    ///
    /// # Errors
    ///
    /// Returns a typed bound, dimension, timeline, or normalization error,
    /// or [`NativeSourcePlaybackError::Failed`] for failed playback.
    pub fn insert_live_source_blocking(
        &self,
        playback: &mut NativeSourcePlayback,
        input: InputId,
        frame: CpuVideoFrame,
    ) -> Result<(), NativeSourcePlaybackError> {
        block_on(self.insert_live_source(playback, input, frame))
    }

    pub(in crate::native_media) async fn insert_live_source(
        &self,
        playback: &mut NativeSourcePlayback,
        input: InputId,
        frame: CpuVideoFrame,
    ) -> Result<(), NativeSourcePlaybackError> {
        if playback.failed {
            return Err(NativeSourcePlaybackError::Failed);
        }
        let (offsets_ns, last_source_pts, last_sequence, clock_domain) =
            validate_live_seed_timing(input, &frame)?;
        let size = frame.payload().dimensions();
        let dimensions = (size.width(), size.height());
        if let Some((expected_width, expected_height)) = playback.registry.dimensions
            && dimensions != (expected_width, expected_height)
        {
            return Err(NativeSourceError::DimensionMismatch {
                input,
                expected_width,
                expected_height,
                actual_width: dimensions.0,
                actual_height: dimensions.1,
            }
            .into());
        }
        let frame_bytes = rgba16f_frame_bytes(input, dimensions.0, dimensions.1)?;
        let replaced_bytes = playback.registry.sources.get(&input).map_or(0, |prefix| {
            frame_bytes.saturating_mul(u64::try_from(prefix.frames.len()).unwrap_or(u64::MAX))
        });
        let count = playback.registry.sources.len()
            + usize::from(!playback.registry.sources.contains_key(&input));
        if count > playback.registry.limits.max_media_inputs {
            return Err(NativeSourceError::TooManySources {
                actual: count,
                maximum: playback.registry.limits.max_media_inputs,
            }
            .into());
        }
        let required = playback
            .registry
            .retained_rgba16f_bytes
            .saturating_sub(replaced_bytes)
            .checked_add(frame_bytes)
            .ok_or(NativeSourceError::RetainedBytesExceeded {
                required: u64::MAX,
                maximum: playback.registry.limits.max_retained_rgba16f_bytes,
            })?;
        if required > playback.registry.limits.max_retained_rgba16f_bytes {
            return Err(NativeSourceError::RetainedBytesExceeded {
                required,
                maximum: playback.registry.limits.max_retained_rgba16f_bytes,
            }
            .into());
        }
        let normalized = self
            .normalizer
            .normalize(&self.context, &frame)
            .await
            .map_err(|error| NativeSourcePlaybackError::Normalize { input, error })?;
        if let Some(previous) = playback.registry.sources.remove(&input) {
            playback.orphan(input, &previous);
        }
        playback.registry.sources.insert(
            input,
            NativeVideoPrefix {
                frames: vec![normalized],
                offsets_ns,
                source_pts_origin: last_source_pts,
                last_source_pts,
                last_sequence,
                clock_domain,
                kind: NativeVideoSourceKind::Live,
                end_of_stream: false,
                in_flight: None,
                available_for_stinger: false,
                pinned_for_stinger: false,
            },
        );
        playback.registry.dimensions = Some(dimensions);
        playback.registry.retained_rgba16f_bytes = required;
        playback.latest.store(input, frame);
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    pub(in crate::native_media) async fn service_source_playback_inner(
        &self,
        playback: &mut NativeSourcePlayback,
        deadline: ClockTime,
        only_input: Option<InputId>,
    ) -> Result<bool, NativeSourcePlaybackError> {
        let mut completed = Vec::with_capacity(playback.registry.sources.len());
        loop {
            match playback.worker.results.try_recv() {
                Ok(result) => completed.push(result),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    return Err(playback.worker.disconnected_error());
                }
            }
        }

        for completed in completed {
            let request = completed.request;
            let input = request.input;
            if let Some(index) = playback
                .orphaned
                .iter()
                .position(|orphaned| *orphaned == request)
            {
                playback.orphaned.swap_remove(index);
                continue;
            }
            let mut window = completed
                .window
                .map_err(|error| NativeSourcePlaybackError::Decode { input, error })?;
            let prefix = playback
                .registry
                .sources
                .get(&input)
                .ok_or(NativeSourcePlaybackError::DecodeContract { input })?;
            if prefix.kind != NativeVideoSourceKind::Decoded || prefix.in_flight != Some(request) {
                return Err(NativeSourcePlaybackError::DecodeContract { input });
            }
            let requested = usize::try_from(request.count.get()).unwrap_or(usize::MAX);
            if window.frames.len() > requested
                || (window.frames.is_empty() && !window.end_of_stream)
                || (!window.end_of_stream && window.frames.len() != requested)
            {
                return Err(NativeSourcePlaybackError::DecodeContract { input });
            }

            if window.frames.is_empty() {
                if request.operation == NativeDecodeOperation::Restart {
                    return Err(NativeSourcePlaybackError::DecodeContract { input });
                }
                let prefix = playback
                    .registry
                    .sources
                    .get_mut(&input)
                    .ok_or(NativeSourcePlaybackError::DecodeContract { input })?;
                prefix.in_flight = None;
                prefix.end_of_stream = true;
                continue;
            }

            let restarting = request.operation == NativeDecodeOperation::Restart;
            let source_pts_origin = if restarting {
                window.frames[0]
                    .timing()
                    .presentation_timestamp()
                    .as_nanos()
            } else {
                prefix.source_pts_origin
            };
            let previous_pts = (!restarting).then_some(prefix.last_source_pts);
            let expected_sequence = if restarting {
                0
            } else {
                prefix
                    .last_sequence
                    .checked_add(1)
                    .ok_or(NativeSourceError::InvalidTimeline { input })?
            };
            let (offsets_ns, last_source_pts, last_sequence) = validate_page_timing(
                input,
                &window.frames,
                source_pts_origin,
                previous_pts,
                expected_sequence,
                prefix.clock_domain,
            )?;
            let (expected_width, expected_height) = playback
                .registry
                .dimensions
                .ok_or(NativeSourceError::InvalidTimeline { input })?;
            for frame in &window.frames {
                let dimensions = frame.payload().dimensions();
                if (dimensions.width(), dimensions.height()) != (expected_width, expected_height) {
                    return Err(NativeSourceError::DimensionMismatch {
                        input,
                        expected_width,
                        expected_height,
                        actual_width: dimensions.width(),
                        actual_height: dimensions.height(),
                    }
                    .into());
                }
            }
            let retained_frames = if restarting { 0 } else { prefix.frames.len() };
            if retained_frames.saturating_add(window.frames.len())
                > usize::try_from(playback.registry.limits.max_video_frames_per_source.get())
                    .unwrap_or(usize::MAX)
            {
                return Err(NativeSourceError::TooManyFrames {
                    input,
                    actual: retained_frames.saturating_add(window.frames.len()),
                    maximum: playback.registry.limits.max_video_frames_per_source.get(),
                }
                .into());
            }
            let frame_bytes = rgba16f_frame_bytes(input, expected_width, expected_height)?;
            let batch_bytes = frame_bytes
                .checked_mul(u64::try_from(window.frames.len()).unwrap_or(u64::MAX))
                .ok_or(NativeSourceError::RetainedBytesExceeded {
                    required: u64::MAX,
                    maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                })?;
            let replaced_bytes = frame_bytes
                .checked_mul(u64::try_from(prefix.frames.len()).unwrap_or(u64::MAX))
                .ok_or(NativeSourceError::RetainedBytesExceeded {
                    required: u64::MAX,
                    maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                })?;
            let retained_bytes = if restarting {
                playback
                    .registry
                    .retained_rgba16f_bytes
                    .checked_sub(replaced_bytes)
                    .ok_or(NativeSourcePlaybackError::DecodeContract { input })?
            } else {
                playback.registry.retained_rgba16f_bytes
            };
            let required_bytes = retained_bytes.checked_add(batch_bytes).ok_or(
                NativeSourceError::RetainedBytesExceeded {
                    required: u64::MAX,
                    maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                },
            )?;
            if required_bytes > playback.registry.limits.max_retained_rgba16f_bytes {
                return Err(NativeSourceError::RetainedBytesExceeded {
                    required: required_bytes,
                    maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                }
                .into());
            }

            let mut normalized = Vec::with_capacity(window.frames.len());
            for frame in &window.frames {
                normalized.push(
                    self.normalizer
                        .normalize(&self.context, frame)
                        .await
                        .map_err(|error| NativeSourcePlaybackError::Normalize { input, error })?,
                );
            }

            let prefix = playback
                .registry
                .sources
                .get_mut(&input)
                .ok_or(NativeSourcePlaybackError::DecodeContract { input })?;
            if restarting {
                prefix.frames.clear();
                prefix.offsets_ns.clear();
                prefix.source_pts_origin = source_pts_origin;
            }
            prefix.frames.append(&mut normalized);
            if let Some(newest) = window.frames.pop() {
                playback.latest.store(input, newest);
            }
            prefix.offsets_ns.extend(offsets_ns);
            prefix.last_source_pts = last_source_pts;
            prefix.last_sequence = last_sequence;
            prefix.end_of_stream = window.end_of_stream;
            prefix.in_flight = None;
            playback.registry.retained_rgba16f_bytes = required_bytes;
        }

        if let Some((width, height)) = playback.registry.dimensions {
            let Some(accounting_input) = playback.registry.sources.keys().next().copied() else {
                return Ok(true);
            };
            let frame_bytes = rgba16f_frame_bytes(accounting_input, width, height)?;
            let eviction_deadlines = playback
                .registry
                .sources
                .keys()
                .map(|input| {
                    (
                        *input,
                        playback.registry.presentation_deadline(*input, deadline),
                    )
                })
                .collect::<BTreeMap<_, _>>();
            for (input, prefix) in &mut playback.registry.sources {
                if only_input.is_some_and(|selected| selected != *input) {
                    continue;
                }
                if prefix.kind == NativeVideoSourceKind::Live {
                    // Live history is a picture-count ring maintained on
                    // ingest, not a deadline window (IN-022).
                    continue;
                }
                let eviction_deadline = playback
                    .registry
                    .frozen_deadlines
                    .get(input)
                    .copied()
                    .or_else(|| eviction_deadlines.get(input).copied())
                    .unwrap_or(deadline);
                let remove = source_eviction_count(
                    &prefix.offsets_ns,
                    prefix.pinned_for_stinger,
                    eviction_deadline,
                );
                prefix.frames.drain(..remove);
                prefix.offsets_ns.drain(..remove);
                let removed_bytes = frame_bytes
                    .checked_mul(u64::try_from(remove).unwrap_or(u64::MAX))
                    .ok_or(NativeSourceError::RetainedBytesExceeded {
                        required: u64::MAX,
                        maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                    })?;
                playback.registry.retained_rgba16f_bytes = playback
                    .registry
                    .retained_rgba16f_bytes
                    .checked_sub(removed_bytes)
                    .ok_or(NativeSourcePlaybackError::DecodeContract { input: *input })?;
            }

            let mut reserved_bytes = playback
                .registry
                .sources
                .values()
                .filter_map(|prefix| prefix.in_flight.map(|request| (prefix, request)))
                .try_fold(0_u64, |reserved, (prefix, request)| {
                    let reserved_frames = if request.operation == NativeDecodeOperation::Restart {
                        usize::try_from(request.count.get())
                            .unwrap_or(usize::MAX)
                            .saturating_sub(prefix.frames.len())
                    } else {
                        usize::try_from(request.count.get()).unwrap_or(usize::MAX)
                    };
                    frame_bytes
                        .checked_mul(u64::try_from(reserved_frames).unwrap_or(u64::MAX))
                        .and_then(|page| reserved.checked_add(page))
                })
                .ok_or(NativeSourceError::RetainedBytesExceeded {
                    required: u64::MAX,
                    maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                })?;
            let inputs = playback
                .registry
                .sources
                .keys()
                .copied()
                .collect::<Vec<_>>();
            for input in inputs {
                if only_input.is_some_and(|selected| selected != input) {
                    continue;
                }
                let prefix = playback
                    .registry
                    .sources
                    .get(&input)
                    .ok_or(NativeSourcePlaybackError::DecodeContract { input })?;
                if prefix.kind != NativeVideoSourceKind::Decoded {
                    continue;
                }
                let restart = prefix.available_for_stinger
                    && prefix
                        .offsets_ns
                        .first()
                        .is_some_and(|first| *first > deadline.as_nanos());
                let allocated = playback
                    .registry
                    .retained_rgba16f_bytes
                    .checked_add(reserved_bytes)
                    .ok_or(NativeSourceError::RetainedBytesExceeded {
                        required: u64::MAX,
                        maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                    })?;
                let source_bytes = frame_bytes
                    .checked_mul(u64::try_from(prefix.frames.len()).unwrap_or(u64::MAX))
                    .ok_or(NativeSourceError::RetainedBytesExceeded {
                        required: u64::MAX,
                        maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                    })?;
                let allocated = if restart {
                    allocated
                        .checked_sub(source_bytes)
                        .ok_or(NativeSourcePlaybackError::DecodeContract { input })?
                } else {
                    allocated
                };
                let budget_frames = playback
                    .registry
                    .limits
                    .max_retained_rgba16f_bytes
                    .saturating_sub(allocated)
                    / frame_bytes;
                let count = if restart && prefix.in_flight.is_none() {
                    let count =
                        u64::from(playback.registry.limits.max_video_frames_per_source.get())
                            .min(budget_frames);
                    u32::try_from(count).ok().and_then(NonZeroU32::new)
                } else {
                    refill_page_size(
                        prefix.frames.len(),
                        prefix.in_flight.is_some(),
                        prefix.end_of_stream,
                        playback.registry.limits.max_video_frames_per_source.get(),
                        budget_frames,
                    )
                };
                let Some(count) = count else { continue };
                let operation = if restart {
                    NativeDecodeOperation::Restart
                } else {
                    NativeDecodeOperation::Continue
                };
                let request = NativeDecodeRequest {
                    input,
                    count,
                    operation,
                };
                let retained_frames = prefix.frames.len();
                let Some(sender) = playback.worker.requests.as_ref() else {
                    return Err(playback.worker.disconnected_error());
                };
                match sender.try_send(request) {
                    Ok(()) => {}
                    Err(TrySendError::Disconnected(_)) => {
                        return Err(playback.worker.disconnected_error());
                    }
                    Err(TrySendError::Full(_)) => {
                        return Err(NativeSourcePlaybackError::WorkerQueueFull);
                    }
                }
                playback
                    .registry
                    .sources
                    .get_mut(&input)
                    .ok_or(NativeSourcePlaybackError::DecodeContract { input })?
                    .in_flight = Some(request);
                let reserved_frames = if restart {
                    usize::try_from(count.get())
                        .unwrap_or(usize::MAX)
                        .saturating_sub(retained_frames)
                } else {
                    usize::try_from(count.get()).unwrap_or(usize::MAX)
                };
                let page_bytes = frame_bytes
                    .checked_mul(u64::try_from(reserved_frames).unwrap_or(u64::MAX))
                    .ok_or(NativeSourceError::RetainedBytesExceeded {
                        required: u64::MAX,
                        maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                    })?;
                reserved_bytes = reserved_bytes.checked_add(page_bytes).ok_or(
                    NativeSourceError::RetainedBytesExceeded {
                        required: u64::MAX,
                        maximum: playback.registry.limits.max_retained_rgba16f_bytes,
                    },
                )?;
            }
        }

        match only_input {
            Some(input) => playback
                .registry
                .sources
                .get(&input)
                .ok_or(NativeSourcePlaybackError::MissingSource { input })
                .map(|prefix| prefix.covers_deadline(deadline)),
            None => Ok(playback
                .registry
                .sources
                .values()
                .all(|prefix| prefix.covers_deadline(deadline))),
        }
    }

    /// Synchronous wrapper for [`Self::service_source_playback`].
    ///
    /// # Errors
    ///
    /// Returns a typed, fatal source contract, decode, normalization, or worker
    /// failure.
    pub fn service_source_playback_blocking(
        &self,
        playback: &mut NativeSourcePlayback,
        deadline: ClockTime,
    ) -> Result<bool, NativeSourcePlaybackError> {
        block_on(self.service_source_playback(playback, deadline))
    }

    /// Synchronous wrapper for [`Self::service_source_playback_for_input`].
    ///
    /// # Errors
    ///
    /// Returns the same failures as
    /// [`Self::service_source_playback_for_input`].
    pub fn service_source_playback_for_input_blocking(
        &self,
        playback: &mut NativeSourcePlayback,
        input: InputId,
        deadline: ClockTime,
    ) -> Result<bool, NativeSourcePlaybackError> {
        block_on(self.service_source_playback_for_input(playback, input, deadline))
    }
}
