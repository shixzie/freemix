//! Opt-in local-file decode and native GPU composition root.
//!
//! [`NativeMediaRuntime::preroll_local_blocking`] launches bounded `FFmpeg` and
//! ffprobe subprocesses synchronously. Call it from a worker thread, even
//! though the function is async so that GPU normalization can remain async.

use std::{
    future::Future,
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    thread,
};

#[cfg(test)]
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    num::NonZeroU32,
    path::{Path, PathBuf},
};

#[cfg(test)]
use fm_audio::{
    AudioCadenceOrigin, AudioSynchronizerLimits, ChannelMapping, ClockMappedAudioSynchronizer,
    InputState, MasterMixer, SourceGain,
};
#[cfg(test)]
use fm_clock::ClockTime;
#[cfg(test)]
use fm_clock::{ClockDomainId as MappingClockDomainId, ClockMapping, ClockSnapshot};
#[cfg(test)]
use fm_codec_ffmpeg::{Adapter, LocalAudioDecoder, LocalVideoDecoder, StreamSelector};
#[cfg(test)]
use fm_compositor::{
    Effect as CompositorEffect, FadeToBlackPosition as CompositorFadeToBlackPosition, PlanError,
    Rgba8 as CompositorRgba8, Rotation as CompositorRotation, StingerPlanError, Transform,
    TransitionError, TransitionKind,
};
#[cfg(test)]
use fm_engine::FrameResult;
#[cfg(test)]
use fm_frame::{AudioBlock, ClockDomainId, CpuVideoFrame, MediaTiming};
#[cfg(test)]
use fm_gpu::{DiagnosticReadback, NativeBackend, NativeTexture};
#[cfg(test)]
use fm_model::SceneLayerRef;
#[cfg(test)]
use fm_model::{
    InputKind, Project, Rotation, SourceRef, StingerAudioPolicy as ModelStingerAudioPolicy,
};
#[cfg(test)]
use fm_sim::{CollectingAudioSink, OverflowPolicy};
#[cfg(test)]
use fm_switcher::{
    BackgroundPlan, FeedLayer, OverlayBorderPreset, OverlayPositionPreset, ProgramFrame,
};
#[cfg(test)]
use fm_types::{AudioFormat, SampleFormat};
#[cfg(test)]
use fm_types::{FrameRate, InputId, SafeAreaGuideSelection, SceneId};

#[cfg(test)]
use fm_overlay_layout::{overlay_border_width, overlay_transform};

mod audio;
mod gpu;
mod plan;

#[cfg(test)]
use audio::*;
pub use audio::{
    NativeAudioLimits, NativeAudioMeters, NativeAudioTelemetry, NativeMasterError,
    NativeMasterRuntime, NativeStingerAudioRuntime,
};
pub use gpu::{
    CapturedStill, NativeDisplayMultiviewRequest, NativeLatestFrames, NativeMediaError,
    NativeMediaPreroll, NativeMediaRuntime, NativeOutputFrame, NativeProgramReadback,
    NativeProjectFrameTelemetry, NativeProjectGrades, NativeProjectRenderOutcome,
    NativeResolvedSource, NativeSlideLayer, NativeSourceError, NativeSourceLimits,
    NativeSourcePlayback, NativeSourcePlaybackError, NativeSourcePreflightError,
    NativeSourceRegistry, NativeSourceRenderError,
};
use gpu::{
    NATIVE_PROJECT_IN_FLIGHT_SLOTS, NativeOverlaySource, NativeProgramOverlay,
    NativeProjectMixPlan, RGBA16_FLOAT_BYTES_PER_PIXEL, native_project_mix_plan,
    stinger_frame_deadline,
};
#[cfg(test)]
use gpu::{render::*, runtime::*, source::*};
#[cfg(test)]
use plan::SCENE_REFRESH_REBUILDS;
pub use plan::*;

struct ThreadWaker(thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => thread::park(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU128, process::Command, thread, time::Duration};

    use fm_clock::ClockDomainId as EngineClockDomainId;
    use fm_command::{CommandEnvelope, IdempotencyKey, Revision, RuntimeGeneration};
    use fm_engine::{
        Engine, EngineCommand, EngineManualTransitionKind, EngineManualTransitionPosition,
        ShowState,
    };
    use fm_frame::{
        AlphaMode, ChromaLocation, ColorMetadata, ColorPrimaries, CpuVideoPlane,
        MatrixCoefficients, SignalRange, TransferFunction, VideoFrameMetadata,
    };
    use fm_frame::{
        Channel, ChannelLayout, CpuVideoPayload, MediaTimestamp, NormalizedDuration,
        NormalizedTimestamp, OriginalTimestamp, PixelFormat, SampleRate, SequenceNumber, TimeBase,
        VideoDimensions,
    };
    use fm_model::{
        Input, InputAudioStripState, InputBalanceBasisPoints, InputDelaySamples, InputGainMilliDb,
        Layer, LayerGeometry, Output, ProjectSettings, Rgba8 as ModelRgba8, Scene as ModelScene,
        SimulatedAudio, SimulatedInput, SimulatedVideo, StartupPolicy, StingerConfig,
        StingerSlotNumber,
    };
    use fm_persistence::{ProjectPosition, ProjectStore, RuntimeRouting, StoredProject};
    use fm_scheduler::FrameNumber;
    use fm_switcher::{
        SwitcherCommand, SwitcherState, TBarPosition, TransitionKind as SwitcherTransitionKind,
    };
    use fm_types::{
        BusId, ColorMetadata as ModelColorMetadata, OutputId, ProjectId, ScanMode, VideoFormat,
    };
    use half::f16;

    use super::*;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    /// A native runtime, or `None` (skipping) where no adapter exists.
    fn native_test_runtime() -> Option<NativeMediaRuntime> {
        #[cfg(target_os = "macos")]
        const BACKEND: NativeBackend = NativeBackend::Metal;
        #[cfg(target_os = "windows")]
        const BACKEND: NativeBackend = NativeBackend::Dx12;
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        const BACKEND: NativeBackend = NativeBackend::Vulkan;
        match NativeMediaRuntime::new_blocking([BACKEND]) {
            Ok(runtime) => Some(runtime),
            Err(error) => {
                assert!(
                    std::env::var("FM_REQUIRE_NATIVE_MEDIA").as_deref() != Ok("1"),
                    "FM_REQUIRE_NATIVE_MEDIA=1: {error}"
                );
                eprintln!("skipping: no native adapter ({error})");
                None
            }
        }
    }

    #[test]
    fn overlay_position_and_border_presets_have_deterministic_geometry() {
        let dimensions = VideoDimensions::new(1_920, 1_080).unwrap();
        assert_eq!(
            overlay_transform(dimensions, OverlayPositionPreset::FullFrame).unwrap(),
            Transform::new(0, 0, 1_920, 1_080, CompositorRotation::Deg0)
        );
        let top_left = overlay_transform(dimensions, OverlayPositionPreset::TopLeft).unwrap();
        assert_eq!(
            top_left,
            Transform::new(33, 33, 640, 360, CompositorRotation::Deg0)
        );
        assert_eq!(
            overlay_transform(dimensions, OverlayPositionPreset::BottomRight).unwrap(),
            Transform::new(1_247, 687, 640, 360, CompositorRotation::Deg0)
        );
        assert_eq!(overlay_border_width(OverlayBorderPreset::None, top_left), 0);
        assert_eq!(
            overlay_border_width(OverlayBorderPreset::ThinWhite, top_left),
            1
        );
        assert_eq!(
            overlay_border_width(OverlayBorderPreset::ThickWhite, top_left),
            3
        );
    }

    fn scene(value: u128) -> SceneId {
        SceneId::new(NonZeroU128::new(value).unwrap())
    }

    fn output(value: u128) -> OutputId {
        OutputId::new(NonZeroU128::new(value).unwrap())
    }

    fn add_output(project: &mut Project, id: OutputId) {
        project.add_output(Output {
            id,
            name: format!("output {id}"),
            video_source: scene(99),
            audio_source: BusId::new(NonZeroU128::new(99).unwrap()),
            startup: StartupPolicy::Stopped,
            required_capabilities: Vec::new(),
        });
    }

    fn native_plan_project(width: u32, height: u32) -> Project {
        let frame_rate = FrameRate::new(30, 1).unwrap();
        Project::new(
            ProjectId::new(NonZeroU128::new(1).unwrap()),
            "native plan",
            ProjectSettings {
                frame_rate,
                video: VideoFormat {
                    dimensions: VideoDimensions::new(width, height).unwrap(),
                    frame_rate,
                    pixel_format: PixelFormat::Rgba8,
                    scan: ScanMode::Progressive,
                    color: ModelColorMetadata::default(),
                },
                audio: mono_audio_format(),
            },
        )
    }

    fn add_leaf(project: &mut Project, id: InputId) {
        project.add_input(Input {
            id,
            name: format!("leaf {id}"),
            kind: InputKind::Simulated(SimulatedInput::new(
                SimulatedVideo::Bars,
                SimulatedAudio::Silence,
            )),
            required_capabilities: Vec::new(),
        });
    }

    fn add_scene_input(
        project: &mut Project,
        id: InputId,
        scene_id: SceneId,
        audio_source: Option<InputId>,
    ) {
        project.add_input(Input {
            id,
            name: format!("scene input {id}"),
            kind: InputKind::Scene {
                scene_id,
                audio_source,
            },
            required_capabilities: Vec::new(),
        });
    }

    fn layer(source: SourceRef, z_order: i32) -> Layer {
        Layer {
            id: {
                // Unique per call, so helper-built layers never share an id.
                static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
                fm_model::LayerId::new(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    .unwrap()
            },
            name: "layer".into(),
            source,
            enabled: true,
            geometry: LayerGeometry::new(0, 0, 4, 2, Rotation::Deg0),
            crop: None,
            mask: None,
            key: None,
            effects: Vec::new(),
            opacity: u8::MAX,
            z_order,
        }
    }

    fn add_scene(project: &mut Project, id: SceneId, layers: Vec<Layer>) {
        project.add_scene(ModelScene {
            id,
            name: format!("scene {id}"),
            background: ModelRgba8::OPAQUE_BLACK,
            layers,
            animation: fm_model::SceneAnimation::default(),
        });
    }

    fn assert_sample_exact(actual: f32, expected: f32) {
        assert_eq!(actual.to_bits(), expected.to_bits());
    }

    fn retained_frame(
        clock_domain: ClockDomainId,
        sequence: u64,
        presentation_timestamp: i64,
    ) -> CpuVideoFrame {
        let timing = MediaTiming::new(
            OriginalTimestamp::new(
                MediaTimestamp::new(presentation_timestamp),
                TimeBase::new(1, 1_000_000_000).unwrap(),
            ),
            NormalizedTimestamp::from_nanos(presentation_timestamp),
            NormalizedDuration::from_nanos(1).unwrap(),
            clock_domain,
            SequenceNumber::new(sequence),
        )
        .unwrap();
        let payload =
            CpuVideoPayload::allocate(PixelFormat::Rgba8, VideoDimensions::new(1, 1).unwrap())
                .unwrap();
        CpuVideoFrame::new(timing, payload)
    }

    fn colored_retained_frame(clock_domain: ClockDomainId, rgba: [u8; 4]) -> CpuVideoFrame {
        solid_retained_frame(clock_domain, rgba, 1, 1)
    }

    fn solid_retained_frame(
        clock_domain: ClockDomainId,
        rgba: [u8; 4],
        width: u32,
        height: u32,
    ) -> CpuVideoFrame {
        let timing = MediaTiming::new(
            OriginalTimestamp::new(
                MediaTimestamp::new(0),
                TimeBase::new(1, 1_000_000_000).unwrap(),
            ),
            NormalizedTimestamp::from_nanos(0),
            NormalizedDuration::from_nanos(1).unwrap(),
            clock_domain,
            SequenceNumber::new(0),
        )
        .unwrap();
        let width = usize::try_from(width).unwrap();
        let height = usize::try_from(height).unwrap();
        let mut bytes = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            bytes.extend_from_slice(&rgba);
        }
        let payload = CpuVideoPayload::new(
            PixelFormat::Rgba8,
            VideoDimensions::new(
                u32::try_from(width).unwrap(),
                u32::try_from(height).unwrap(),
            )
            .unwrap(),
            vec![CpuVideoPlane::new(width * 4, bytes).unwrap()],
        )
        .unwrap();
        CpuVideoFrame::new(timing, payload)
            .with_metadata(VideoFrameMetadata::new(
                ColorMetadata {
                    primaries: ColorPrimaries::Bt709,
                    transfer: TransferFunction::Srgb,
                    matrix: MatrixCoefficients::Identity,
                    range: SignalRange::Full,
                    chroma_location: ChromaLocation::Center,
                },
                Some(AlphaMode::Straight),
            ))
            .unwrap()
    }

    fn live_solid_frame(
        clock_domain: ClockDomainId,
        sequence: u64,
        presentation_ns: u64,
        rgba: [u8; 4],
        width: u32,
        height: u32,
    ) -> CpuVideoFrame {
        use fm_frame::MediaTimestamp;
        let timing = MediaTiming::new(
            OriginalTimestamp::new(
                MediaTimestamp::new(i64::try_from(presentation_ns).unwrap()),
                TimeBase::new(1, 1_000_000_000).unwrap(),
            ),
            NormalizedTimestamp::from_nanos(i64::try_from(presentation_ns).unwrap()),
            NormalizedDuration::from_nanos(1_000_000_000).unwrap(),
            clock_domain,
            SequenceNumber::new(sequence),
        )
        .unwrap();
        let width_usize = usize::try_from(width).unwrap();
        let height_usize = usize::try_from(height).unwrap();
        let mut bytes = Vec::with_capacity(width_usize * height_usize * 4);
        for _ in 0..width_usize * height_usize {
            bytes.extend_from_slice(&rgba);
        }
        let payload = CpuVideoPayload::new(
            PixelFormat::Rgba8,
            VideoDimensions::new(width, height).unwrap(),
            vec![CpuVideoPlane::new(width_usize * 4, bytes).unwrap()],
        )
        .unwrap();
        CpuVideoFrame::new(timing, payload)
            .with_metadata(VideoFrameMetadata::new(
                ColorMetadata {
                    primaries: ColorPrimaries::Bt709,
                    transfer: TransferFunction::Srgb,
                    matrix: MatrixCoefficients::Identity,
                    range: SignalRange::Full,
                    chroma_location: ChromaLocation::Center,
                },
                Some(AlphaMode::Straight),
            ))
            .unwrap()
    }

    fn rgba16f_components(bytes: &[u8]) -> [f32; 4] {
        std::array::from_fn(|component| {
            let offset = component * 2;
            f16::from_bits(u16::from_le_bytes([bytes[offset], bytes[offset + 1]])).to_f32()
        })
    }

    fn rgba16f_pixel(bytes: &[u8], width: u32, x: u32, y: u32) -> [f32; 4] {
        let offset = usize::try_from((y * width + x) * 8).unwrap();
        rgba16f_components(&bytes[offset..offset + 8])
    }

    /// A frame whose left half is `left` and right half is `right`.
    fn split_retained_frame(
        clock_domain: ClockDomainId,
        left: [u8; 4],
        right: [u8; 4],
        width: u32,
        height: u32,
    ) -> CpuVideoFrame {
        let timing = MediaTiming::new(
            OriginalTimestamp::new(
                MediaTimestamp::new(0),
                TimeBase::new(1, 1_000_000_000).unwrap(),
            ),
            NormalizedTimestamp::from_nanos(0),
            NormalizedDuration::from_nanos(1).unwrap(),
            clock_domain,
            SequenceNumber::new(0),
        )
        .unwrap();
        let width_usize = usize::try_from(width).unwrap();
        let height_usize = usize::try_from(height).unwrap();
        let mut bytes = Vec::with_capacity(width_usize * height_usize * 4);
        for y in 0..height_usize {
            for x in 0..width_usize {
                let _ = y;
                bytes.extend_from_slice(if x < width_usize / 2 { &left } else { &right });
            }
        }
        let payload = CpuVideoPayload::new(
            PixelFormat::Rgba8,
            VideoDimensions::new(width, height).unwrap(),
            vec![CpuVideoPlane::new(width_usize * 4, bytes).unwrap()],
        )
        .unwrap();
        CpuVideoFrame::new(timing, payload)
            .with_metadata(VideoFrameMetadata::new(
                ColorMetadata {
                    primaries: ColorPrimaries::Bt709,
                    transfer: TransferFunction::Srgb,
                    matrix: MatrixCoefficients::Identity,
                    range: SignalRange::Full,
                    chroma_location: ChromaLocation::Center,
                },
                Some(AlphaMode::Straight),
            ))
            .unwrap()
    }

    #[cfg(target_os = "macos")]
    fn create_local_stinger_fixture(directory: &std::path::Path) -> std::path::PathBuf {
        let raw = directory.join("stinger.rgba");
        let output = directory.join("stinger.mkv");
        let mut frames = Vec::with_capacity(12 * 2 * 2 * 4);
        for frame in 0..12 {
            let color = if frame == 11 {
                [255, 255, 0, 255]
            } else {
                [0, 255, 0, u8::try_from(frame * 23).unwrap()]
            };
            for _ in 0..4 {
                frames.extend_from_slice(&color);
            }
        }
        std::fs::write(&raw, frames).unwrap();
        let status = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "rawvideo",
                "-pixel_format",
                "rgba",
                "-video_size",
                "2x2",
                "-framerate",
                "30",
                "-i",
            ])
            .arg(&raw)
            .args([
                "-frames:v",
                "12",
                "-vf",
                "setsar=1/1,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=full",
                "-c:v",
                "ffv1",
                "-pix_fmt",
                "bgra",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "iec61966-2-1",
                "-colorspace",
                "rgb",
                "-color_range",
                "pc",
            ])
            .arg(&output)
            .status()
            .unwrap();
        assert!(status.success());
        output
    }

    fn mono_audio_format() -> AudioFormat {
        AudioFormat {
            sample_rate: SampleRate::new(48_000).unwrap(),
            sample_format: SampleFormat::F32,
            channels: ChannelLayout::new(vec![Channel::Mono]).unwrap(),
        }
    }

    fn audio_block(
        sequence: u64,
        start_sample: u64,
        samples: &[f32],
        format: &AudioFormat,
        clock_domain: ClockDomainId,
    ) -> AudioBlock {
        let end_sample = start_sample + u64::try_from(samples.len()).unwrap();
        AudioBlock::new(
            output_audio_timing(
                sequence,
                start_sample,
                end_sample,
                format.sample_rate.hertz(),
                clock_domain,
            )
            .unwrap(),
            format.sample_rate,
            format.channels.clone(),
            vec![samples.to_vec()],
        )
        .unwrap()
    }

    struct TestAudioChunk {
        start_sample: u64,
        samples: Vec<f32>,
    }

    fn audio_chunk(start_sample: u64, samples: &[f32]) -> TestAudioChunk {
        TestAudioChunk {
            start_sample,
            samples: samples.to_vec(),
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    fn audio_source(chunks: Vec<TestAudioChunk>, end_of_stream: bool) -> NativeAudioSource {
        audio_source_at_master(&chunks, end_of_stream, 0)
    }

    fn audio_source_at_master(
        chunks: &[TestAudioChunk],
        end_of_stream: bool,
        master_origin_sample: u64,
    ) -> NativeAudioSource {
        audio_source_at_master_with_limits(
            chunks,
            end_of_stream,
            master_origin_sample,
            AudioSynchronizerLimits::default(),
        )
    }

    fn audio_source_at_master_with_limits(
        chunks: &[TestAudioChunk],
        end_of_stream: bool,
        master_origin_sample: u64,
        limits: AudioSynchronizerLimits,
    ) -> NativeAudioSource {
        let format = mono_audio_format();
        let clock_domain = ClockDomainId::new(NonZeroU128::new(9).unwrap());
        let first_sample = chunks.first().map_or(0, |chunk| chunk.start_sample);
        let first_timestamp =
            normalized_sample_endpoint(i128::from(first_sample), format.sample_rate.hertz())
                .unwrap();
        let mapping_domain = MappingClockDomainId::new(clock_domain.get());
        let mapping = ClockMapping::new(
            ClockSnapshot::new(mapping_domain, ClockTime::ZERO),
            ClockSnapshot::new(mapping_domain, ClockTime::ZERO),
            0,
        )
        .unwrap();
        let mut synchronizer = ClockMappedAudioSynchronizer::new(
            format.sample_rate,
            format.sample_rate,
            format.channels.clone(),
            mapping,
            AudioCadenceOrigin::new(
                NormalizedTimestamp::from_nanos(first_timestamp),
                first_sample,
            ),
            AudioCadenceOrigin::new(
                NormalizedTimestamp::from_nanos(
                    normalized_sample_endpoint(
                        i128::from(master_origin_sample),
                        format.sample_rate.hertz(),
                    )
                    .unwrap(),
                ),
                master_origin_sample,
            ),
            limits,
        )
        .unwrap();
        let blocks = chunks
            .iter()
            .enumerate()
            .map(|(sequence, chunk)| {
                audio_block(
                    u64::try_from(sequence).unwrap(),
                    chunk.start_sample,
                    &chunk.samples,
                    &format,
                    clock_domain,
                )
            })
            .collect::<Vec<_>>();
        synchronizer.push_batch(&blocks).unwrap();
        let next_sample = chunks.last().map_or(first_sample, |chunk| {
            chunk.start_sample + u64::try_from(chunk.samples.len()).unwrap()
        });
        NativeAudioSource::decoded(
            synchronizer,
            AudioCadenceOrigin::new(NormalizedTimestamp::from_nanos(0), 0),
            ValidatedAudioPage {
                next_sample,
                next_sequence: u64::try_from(chunks.len()).unwrap(),
                charge: NativeAudioCharge::default(),
            },
            0,
            end_of_stream,
            0,
            0,
        )
    }

    fn frame_result(frame: u64, primary: InputId, secondary: Option<InputId>) -> FrameResult {
        frame_result_with_mix(frame, primary, secondary, u32::from(secondary.is_some()), 2)
    }

    fn frame_result_with_mix(
        frame: u64,
        primary: InputId,
        secondary: Option<InputId>,
        mix_numerator: u32,
        mix_denominator: u32,
    ) -> FrameResult {
        let mix_end_numerator = if secondary.is_some() {
            mix_numerator.saturating_add(1).min(mix_denominator)
        } else {
            0
        };
        frame_result_with_interval(
            frame,
            primary,
            secondary,
            mix_numerator,
            mix_denominator,
            mix_numerator,
            mix_end_numerator,
        )
    }

    fn frame_result_with_interval(
        frame: u64,
        primary: InputId,
        secondary: Option<InputId>,
        mix_numerator: u32,
        mix_denominator: u32,
        mix_start_numerator: u32,
        mix_end_numerator: u32,
    ) -> FrameResult {
        frame_result_with_transition_interval(
            frame,
            primary,
            secondary,
            secondary.map(|_| SwitcherTransitionKind::Fade),
            mix_numerator,
            mix_denominator,
            mix_start_numerator,
            mix_end_numerator,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn frame_result_with_transition_interval(
        frame: u64,
        primary: InputId,
        secondary: Option<InputId>,
        transition_kind: Option<SwitcherTransitionKind>,
        mix_numerator: u32,
        mix_denominator: u32,
        mix_start_numerator: u32,
        mix_end_numerator: u32,
    ) -> FrameResult {
        FrameResult {
            audio_mixer_updates: Vec::new(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_overrides: Vec::new(),
            manual_transition: false,
            fade_to_black: fm_switcher::FadeToBlackFrame::LIVE,
            overlays: std::array::from_fn(|_| fm_switcher::OverlayChannelState::empty()),
            input_audio_strip_updates: Vec::new(),
            titles: Vec::new(),
            scenes: Vec::new(),
            titles_shown: Vec::new(),
            slideshows: Vec::new(),
            replay: Vec::new(),
            media: Vec::new(),
            frame: FrameNumber::new(frame),
            deadline: ClockTime::ZERO,
            program: ProgramFrame {
                primary,
                secondary,
                transition_kind,
                mix_numerator,
                mix_denominator,
                mix_start_numerator,
                mix_end_numerator,
            },
            events: Vec::new(),
            logical_outputs: fm_switcher::OutputRoutingFrame::empty(),
            secondary_mixes: fm_switcher::MixBankFrame::empty(),
            scoreboard_expiries: Vec::new(),
            scoreboard_field_updates: Vec::new(),
            revision: Revision::new(0),
            runtime_generation: RuntimeGeneration::new(0),
        }
    }

    /// A project with many media inputs divides the retained audio budget so
    /// that one source holds fewer samples than a full proportional refill
    /// page reserves. The refill must shrink to what the source can hold
    /// instead of failing the whole master on the first uncovered frame.
    #[test]
    fn audio_refill_shrinks_to_a_source_capacity_below_one_full_page() {
        let source = input(1);
        let full_page = proportional_page_samples(
            NativeAudioLimits::default().max_blocks_per_page,
            NativeAudioLimits::default(),
        )
        .unwrap();
        // Sixteen media inputs split the default retained budget so that one
        // source's share is below one full page.
        let capacity = (NativeAudioLimits::default().max_retained_samples - 1_920 * 17) / 16;
        assert!(capacity < full_page);
        let mut master = audio_test_master(&[(source, 0.5)], 1);
        master.sources.insert(
            source,
            audio_source_at_master_with_limits(
                &[audio_chunk(0, &[0.5; 1_024])],
                false,
                0,
                AudioSynchronizerLimits::new(32, capacity, 64 << 20, 1_920).unwrap(),
            ),
        );

        let serviced = master.service_next_frame();

        assert!(
            matches!(serviced, Ok(false)),
            "an uncovered frame must wait for a refill that fits: {serviced:?}"
        );
        let reservation = master.sources[&source]
            .in_flight
            .expect("a refill that fits the source was requested");
        assert!(reservation.charge.samples <= capacity);
    }

    fn audio_test_master(sources: &[(InputId, f32)], sink_blocks: usize) -> NativeMasterRuntime {
        let format = mono_audio_format();
        let mut mixer = MasterMixer::new(format.clone()).unwrap();
        let mut audio_sources = BTreeMap::new();
        let samples_per_source = 3 * 1_920;
        for &(input, sample) in sources {
            mixer
                .add_input(
                    input,
                    format.clone(),
                    ChannelMapping::identity(format.channels.clone()).unwrap(),
                    InputState {
                        follow_video: true,
                        ..InputState::default()
                    },
                )
                .unwrap();
            audio_sources.insert(
                input,
                audio_source(
                    vec![audio_chunk(0, &vec![sample; samples_per_source])],
                    true,
                ),
            );
        }
        let scratch = NativeAudioScratch::new(
            1,
            fm_audio::MAX_SAMPLES_PER_BLOCK,
            &audio_sources,
            NativeAudioLimits::default().max_retained_blocks,
        );
        NativeMasterRuntime::test_master(
            format,
            FrameRate::new(25, 1).unwrap(),
            ClockDomainId::new(NonZeroU128::new(9).unwrap()),
            mixer,
            CollectingAudioSink::new(sink_blocks, OverflowPolicy::DropOldest).unwrap(),
            audio_sources,
            NativeAudioLimits {
                sink_blocks,
                ..NativeAudioLimits::default()
            },
            scratch,
        )
    }

    fn silent_test_master(input: InputId, sink_blocks: usize) -> NativeMasterRuntime {
        let format = mono_audio_format();
        let mut mixer = MasterMixer::new(format.clone()).unwrap();
        mixer
            .add_input(
                input,
                format.clone(),
                ChannelMapping::identity(format.channels.clone()).unwrap(),
                InputState {
                    follow_video: true,
                    ..InputState::default()
                },
            )
            .unwrap();
        let sources = BTreeMap::from([(input, NativeAudioSource::silence())]);
        let scratch = NativeAudioScratch::new(
            1,
            fm_audio::MAX_SAMPLES_PER_BLOCK,
            &sources,
            NativeAudioLimits::default().max_retained_blocks,
        );
        NativeMasterRuntime::test_master(
            format,
            FrameRate::new(25, 1).unwrap(),
            ClockDomainId::new(NonZeroU128::new(9).unwrap()),
            mixer,
            CollectingAudioSink::new(sink_blocks, OverflowPolicy::DropOldest).unwrap(),
            sources,
            NativeAudioLimits {
                sink_blocks,
                ..NativeAudioLimits::default()
            },
            scratch,
        )
    }

    #[test]
    fn native_project_plan_accepts_empty_scene_and_ignores_unreachable_scene() {
        let mut leaf_only = native_plan_project(4, 2);
        add_leaf(&mut leaf_only, input(9));
        let leaf_plan =
            NativeProjectPlan::compile(&leaf_only, NativeProjectLimits::default()).unwrap();
        assert_eq!(leaf_plan.peak_rgba16f_targets(), 4);
        assert_eq!(leaf_plan.transient_rgba16f_bytes(), 4 * 4 * 2 * 8);

        let mut project = native_plan_project(4, 2);
        add_scene_input(&mut project, input(1), scene(10), None);
        add_scene(&mut project, scene(10), Vec::new());
        add_scene(&mut project, scene(99), Vec::new());

        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();

        assert_eq!(plan.scene_order().collect::<Vec<_>>(), vec![scene(10)]);
        assert_eq!(plan.active_layer_count(), 0);
        assert_eq!(plan.peak_rgba16f_targets(), 5);
        assert_eq!(plan.transient_rgba16f_bytes(), 5 * 4 * 2 * 8);
        assert_eq!(
            plan.video_route(input(1)),
            Some(NativeVideoRoute::Scene(scene(10)))
        );
        assert_eq!(plan.audio_route(input(1)), Some(NativeAudioRoute::Silence));
    }

    #[test]
    fn native_program_feeds_show_the_previous_committed_picture() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(81).unwrap());
        let program = input(1);
        let feed = input(2);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::RetainedFrame {
                    input: program,
                    frame: colored_retained_frame(clock_domain, [255, 0, 0, 255]),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(1, 1);
        add_leaf(&mut project, program);
        project.add_input(Input {
            id: feed,
            name: "program feed".into(),
            kind: InputKind::MixFeed(fm_model::MixFeed::Program),
            required_capabilities: Vec::new(),
        });
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        assert_eq!(plan.feed(feed), Some(fm_model::MixFeed::Program));

        let first = runtime
            .render_project_frame_result_blocking(
                playback.registry(),
                &plan,
                &frame_result(0, program, None),
            )
            .unwrap();
        let first_pixels =
            rgba16f_components(&block_on(runtime.diagnostic_readback(&first)).unwrap().bytes);
        assert!(
            first_pixels[0] > 0.5 && first_pixels[0] > first_pixels[2] * 2.0,
            "tick one shows the red leaf"
        );
        let committed = runtime
            .copy_feed_texture_blocking(plan.dimensions(), &first)
            .unwrap();

        let repeated = runtime
            .render_project_frame_result_with_stingers_and_feeds_blocking(
                playback.registry(),
                playback.registry(),
                &plan,
                &frame_result(1, feed, None),
                NativeFeedFrames {
                    program: Some(&committed),
                    preview: None,
                },
            )
            .unwrap();
        let repeated_pixels = rgba16f_components(
            &block_on(runtime.diagnostic_readback(&repeated))
                .unwrap()
                .bytes,
        );
        assert!(
            repeated_pixels[0] > 0.5 && repeated_pixels[0] > repeated_pixels[2] * 2.0,
            "the Program feed repeats the committed red picture"
        );

        let black = runtime
            .render_project_frame_result_blocking(
                playback.registry(),
                &plan,
                &frame_result(1, feed, None),
            )
            .unwrap();
        let black_pixels =
            rgba16f_components(&block_on(runtime.diagnostic_readback(&black)).unwrap().bytes);
        assert!(
            black_pixels.iter().take(3).all(|channel| *channel < 0.05),
            "a feed with no committed picture is black"
        );
    }

    #[test]
    fn native_scene_layers_show_committed_feed_pictures() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(82).unwrap());
        let program = input(1);
        let feed = input(2);
        let scene_input = input(3);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::RetainedFrame {
                    input: program,
                    frame: solid_retained_frame(clock_domain, [255, 0, 0, 255], 4, 2),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, program);
        project.add_input(Input {
            id: feed,
            name: "program feed".into(),
            kind: InputKind::MixFeed(fm_model::MixFeed::Program),
            required_capabilities: Vec::new(),
        });
        add_scene_input(&mut project, scene_input, scene(10), None);
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(feed), 0)],
        );
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();

        let first = runtime
            .render_project_frame_result_blocking(
                playback.registry(),
                &plan,
                &frame_result(0, program, None),
            )
            .unwrap();
        let committed = runtime
            .copy_feed_texture_blocking(plan.dimensions(), &first)
            .unwrap();

        let layered = runtime
            .render_project_frame_result_with_stingers_and_feeds_blocking(
                playback.registry(),
                playback.registry(),
                &plan,
                &frame_result(1, scene_input, None),
                NativeFeedFrames {
                    program: Some(&committed),
                    preview: None,
                },
            )
            .unwrap();
        let layered_pixels = rgba16f_components(
            &block_on(runtime.diagnostic_readback(&layered))
                .unwrap()
                .bytes,
        );
        assert!(
            layered_pixels[0] > 0.5 && layered_pixels[0] > layered_pixels[2] * 2.0,
            "the scene layer repeats the committed red picture"
        );

        let black = runtime
            .render_project_frame_result_blocking(
                playback.registry(),
                &plan,
                &frame_result(1, scene_input, None),
            )
            .unwrap();
        let black_pixels =
            rgba16f_components(&block_on(runtime.diagnostic_readback(&black)).unwrap().bytes);
        assert!(
            black_pixels.iter().take(3).all(|channel| *channel < 0.05),
            "a feed layer with no committed picture is black"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // crop and layer grade in one render contract
    fn native_feed_scene_layers_take_their_crop_and_grade() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(83).unwrap());
        let program = input(1);
        let feed = input(2);
        let cropped_scene_input = input(3);
        let graded_scene_input = input(4);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::RetainedFrame {
                    input: program,
                    frame: split_retained_frame(
                        clock_domain,
                        [255, 0, 0, 255],
                        [0, 0, 255, 255],
                        4,
                        2,
                    ),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, program);
        project.add_input(Input {
            id: feed,
            name: "program feed".into(),
            kind: InputKind::MixFeed(fm_model::MixFeed::Program),
            required_capabilities: Vec::new(),
        });

        let mut cropped_layer = layer(SourceRef::Input(feed), 0);
        cropped_layer.crop = Some(fm_model::CropRect::new(0, 0, 2, 2));
        add_scene_input(&mut project, cropped_scene_input, scene(10), None);
        add_scene(&mut project, scene(10), vec![cropped_layer]);

        let graded_layer = layer(SourceRef::Input(feed), 0);
        let graded_layer_id = graded_layer.id;
        add_scene_input(&mut project, graded_scene_input, scene(11), None);
        add_scene(&mut project, scene(11), vec![graded_layer]);

        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let first = runtime
            .render_project_frame_result_blocking(
                playback.registry(),
                &plan,
                &frame_result(0, program, None),
            )
            .unwrap();
        let committed = runtime
            .copy_feed_texture_blocking(plan.dimensions(), &first)
            .unwrap();
        let feeds = NativeFeedFrames {
            program: Some(&committed),
            preview: None,
        };

        // The layer's crop selects the committed picture's left half and
        // stretches it across the layer's geometry.
        let cropped = runtime
            .render_project_frame_result_with_stingers_and_feeds_blocking(
                playback.registry(),
                playback.registry(),
                &plan,
                &frame_result(1, cropped_scene_input, None),
                feeds,
            )
            .unwrap();
        let cropped = block_on(runtime.diagnostic_readback(&cropped)).unwrap();
        let left = rgba16f_pixel(&cropped.bytes, 4, 0, 0);
        let right = rgba16f_pixel(&cropped.bytes, 4, 3, 0);
        assert!(
            left[0] > 0.5 && right[0] > 0.5 && right[2] < 0.1,
            "the left-half crop fills the layer with red"
        );

        // The layer's own grade desaturates both halves of the committed
        // picture.
        let mut grading = fm_model::ProjectGrading::default();
        grading
            .set_layer(
                SceneLayerRef::new(scene(11), graded_layer_id),
                Some(fm_model::GradeSource::Inline(Box::new(fm_grade::Grade {
                    saturation_permille: 0,
                    ..fm_grade::Grade::IDENTITY
                }))),
            )
            .unwrap();
        let compiled =
            fm_engine::CompiledProjectGrades::compile_grading(&grading, &BTreeMap::new()).unwrap();
        plan.set_grades(
            runtime
                .prepare_project_grades_blocking(1, &compiled)
                .unwrap(),
        );
        let graded = runtime
            .render_project_frame_result_with_stingers_and_feeds_blocking(
                playback.registry(),
                playback.registry(),
                &plan,
                &frame_result(1, graded_scene_input, None),
                feeds,
            )
            .unwrap();
        let graded = block_on(runtime.diagnostic_readback(&graded)).unwrap();
        for x in [0_u32, 3] {
            let pixel = rgba16f_pixel(&graded.bytes, 4, x, 0);
            assert!(
                (pixel[0] - pixel[1]).abs() < 0.05 && (pixel[1] - pixel[2]).abs() < 0.05,
                "layer grade desaturates the committed picture at x={x}: {pixel:?}"
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // Program and scene-layer input grade in one contract
    fn native_feed_inputs_take_their_input_grade() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(84).unwrap());
        let program = input(1);
        let feed = input(2);
        let scene_input = input(3);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::RetainedFrame {
                    input: program,
                    frame: split_retained_frame(
                        clock_domain,
                        [255, 0, 0, 255],
                        [0, 0, 255, 255],
                        4,
                        2,
                    ),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, program);
        project.add_input(Input {
            id: feed,
            name: "program feed".into(),
            kind: InputKind::MixFeed(fm_model::MixFeed::Program),
            required_capabilities: Vec::new(),
        });
        add_scene_input(&mut project, scene_input, scene(10), None);
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(feed), 0)],
        );
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let first = runtime
            .render_project_frame_result_blocking(
                playback.registry(),
                &plan,
                &frame_result(0, program, None),
            )
            .unwrap();
        let committed = runtime
            .copy_feed_texture_blocking(plan.dimensions(), &first)
            .unwrap();
        let feeds = NativeFeedFrames {
            program: Some(&committed),
            preview: None,
        };
        let ungraded = runtime
            .render_project_frame_result_with_stingers_and_feeds_blocking(
                playback.registry(),
                playback.registry(),
                &plan,
                &frame_result(1, feed, None),
                feeds,
            )
            .unwrap();
        let ungraded = block_on(runtime.diagnostic_readback(&ungraded)).unwrap();
        assert!(
            rgba16f_pixel(&ungraded.bytes, 4, 0, 0)[0] > 0.5
                && rgba16f_pixel(&ungraded.bytes, 4, 3, 0)[2] > 0.5,
            "the ungraded feed keeps the committed red and blue halves"
        );

        let mut grading = fm_model::ProjectGrading::default();
        grading
            .set_input(
                feed,
                Some(fm_model::GradeSource::Inline(Box::new(fm_grade::Grade {
                    saturation_permille: 0,
                    ..fm_grade::Grade::IDENTITY
                }))),
            )
            .unwrap();
        let compiled =
            fm_engine::CompiledProjectGrades::compile_grading(&grading, &BTreeMap::new()).unwrap();
        plan.set_grades(
            runtime
                .prepare_project_grades_blocking(1, &compiled)
                .unwrap(),
        );
        for program in [feed, scene_input] {
            let graded = runtime
                .render_project_frame_result_with_stingers_and_feeds_blocking(
                    playback.registry(),
                    playback.registry(),
                    &plan,
                    &frame_result(1, program, None),
                    feeds,
                )
                .unwrap();
            let graded = block_on(runtime.diagnostic_readback(&graded)).unwrap();
            for x in [0_u32, 3] {
                let pixel = rgba16f_pixel(&graded.bytes, 4, x, 0);
                assert!(
                    (pixel[0] - pixel[1]).abs() < 0.05 && (pixel[1] - pixel[2]).abs() < 0.05,
                    "the feed input grade desaturates {program} at x={x}: {pixel:?}"
                );
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one contract over leaf and scene targets
    fn native_cropped_aliases_select_their_project_region() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(85).unwrap());
        let leaf = input(1);
        let leaf_alias = input(2);
        let leaf_scene_input = input(3);
        let scene_input = input(5);
        let scene_alias = input(6);
        let scene_layer_input = input(7);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::RetainedFrame {
                    input: leaf,
                    frame: split_retained_frame(
                        clock_domain,
                        [255, 0, 0, 255],
                        [0, 0, 255, 255],
                        4,
                        2,
                    ),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, leaf);
        project.add_input(Input {
            id: leaf_alias,
            name: "leaf alias".into(),
            kind: InputKind::Alias {
                target: leaf,
                crop: Some(fm_model::CropRect::new(0, 0, 2, 2)),
                effects: Vec::new(),
                opacity: u8::MAX,
                mask: None,
            },
            required_capabilities: Vec::new(),
        });
        add_scene_input(&mut project, leaf_scene_input, scene(10), None);
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(leaf_alias), 0)],
        );
        add_scene_input(&mut project, scene_input, scene(12), None);
        add_scene(
            &mut project,
            scene(12),
            vec![layer(SourceRef::Input(leaf), 0)],
        );
        project.add_input(Input {
            id: scene_alias,
            name: "scene alias".into(),
            kind: InputKind::Alias {
                target: scene_input,
                crop: Some(fm_model::CropRect::new(0, 0, 2, 2)),
                effects: Vec::new(),
                opacity: u8::MAX,
                mask: None,
            },
            required_capabilities: Vec::new(),
        });
        add_scene_input(&mut project, scene_layer_input, scene(13), None);
        add_scene(
            &mut project,
            scene(13),
            vec![layer(SourceRef::Input(scene_alias), 0)],
        );
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();

        for program in [leaf_alias, leaf_scene_input, scene_alias, scene_layer_input] {
            let frame = runtime
                .render_project_frame_result_blocking(
                    playback.registry(),
                    &plan,
                    &frame_result(0, program, None),
                )
                .unwrap();
            let frame = block_on(runtime.diagnostic_readback(&frame)).unwrap();
            let pixel = rgba16f_pixel(&frame.bytes, 4, 3, 0);
            assert!(
                pixel[0] > 0.5 && pixel[2] < 0.1,
                "cropped alias {program} selects the red left half: {pixel:?}"
            );
        }
    }

    #[test]
    fn native_alias_effects_apply_to_direct_and_scene_pictures() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(88).unwrap());
        let leaf = input(1);
        let plain_alias = input(2);
        let effected_alias = input(3);
        let scene_input = input(4);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::RetainedFrame {
                    input: leaf,
                    frame: split_retained_frame(
                        clock_domain,
                        [255, 0, 0, 255],
                        [0, 0, 255, 255],
                        4,
                        2,
                    ),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, leaf);
        for (id, effects) in [
            (plain_alias, Vec::new()),
            (
                effected_alias,
                vec![fm_model::LayerEffect::new("saturation", vec![-100])],
            ),
        ] {
            project.add_input(Input {
                id,
                name: format!("alias {id}"),
                kind: InputKind::Alias {
                    target: leaf,
                    crop: None,
                    effects,
                    opacity: u8::MAX,
                    mask: None,
                },
                required_capabilities: Vec::new(),
            });
        }
        add_scene_input(&mut project, scene_input, scene(10), None);
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(effected_alias), 0)],
        );
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();

        let read = |program| {
            let frame = runtime
                .render_project_frame_result_blocking(
                    playback.registry(),
                    &plan,
                    &frame_result(0, program, None),
                )
                .unwrap();
            block_on(runtime.diagnostic_readback(&frame)).unwrap()
        };
        let unescaped = read(plain_alias);
        let first = rgba16f_pixel(&unescaped.bytes, 4, 0, 0);
        let last = rgba16f_pixel(&unescaped.bytes, 4, 3, 0);
        assert!(
            first[0] > 0.5 && first[2] < 0.1 && last[2] > 0.5 && last[0] < 0.1,
            "the plain alias keeps the red and blue halves"
        );
        for program in [effected_alias, scene_input] {
            let effected = read(program);
            for x in [0_u32, 3] {
                let pixel = rgba16f_pixel(&effected.bytes, 4, x, 0);
                assert!(
                    (pixel[0] - pixel[1]).abs() < 0.05 && (pixel[1] - pixel[2]).abs() < 0.05,
                    "the alias effect desaturates {program} at x={x}: {pixel:?}"
                );
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // overlay and per-mix fade-to-black in one pipeline
    fn native_mix_overlay_draws_another_mix_program() {
        use fm_switcher::{MixBankFrame, MixFrame, MixId, MixLayer, OVERLAY_CHANNEL_COUNT};

        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(90).unwrap());
        let leaf = input(1);
        let overlay_leaf = input(2);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [
                    NativeResolvedSource::RetainedFrame {
                        input: leaf,
                        frame: solid_retained_frame(clock_domain, [255, 0, 0, 255], 4, 2),
                    },
                    NativeResolvedSource::RetainedFrame {
                        input: overlay_leaf,
                        frame: solid_retained_frame(clock_domain, [0, 0, 255, 255], 4, 2),
                    },
                ],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, leaf);
        add_leaf(&mut project, overlay_leaf);
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let green = runtime
            .upload_still_blocking(&solid_retained_frame(clock_domain, [0, 255, 0, 255], 4, 2))
            .unwrap();
        let mix_two = MixId::new(2).unwrap();
        let overlay_mix = MixId::new(3).unwrap();
        let mix_two_frame = MixFrame {
            mix: mix_two,
            primary: MixLayer::Input(leaf),
            secondary: None,
            transition_kind: None,
            mix_numerator: 0,
            mix_denominator: 1,
            mix_start_numerator: 0,
            mix_end_numerator: 0,
            preview: None,
            overlays: std::array::from_fn(|channel| {
                (channel == 0).then_some(fm_switcher::MixOverlay {
                    source: MixLayer::Mix {
                        mix: overlay_mix,
                        frame: 0,
                    },
                    opacity: u8::MAX,
                })
            }),
            fade_to_black: fm_switcher::FadeToBlackFrame::LIVE,
            audio: fm_switcher::MixAudio {
                primary: fm_switcher::MixAudioSource::Input(leaf),
                secondary: None,
                numerator: 0,
                denominator: 1,
            },
        };
        let overlay_frame = MixFrame {
            mix: overlay_mix,
            primary: MixLayer::Input(overlay_leaf),
            secondary: None,
            transition_kind: None,
            mix_numerator: 0,
            mix_denominator: 1,
            mix_start_numerator: 0,
            mix_end_numerator: 0,
            preview: None,
            overlays: [None; OVERLAY_CHANNEL_COUNT],
            fade_to_black: fm_switcher::FadeToBlackFrame::LIVE,
            audio: fm_switcher::MixAudio {
                primary: fm_switcher::MixAudioSource::Input(overlay_leaf),
                secondary: None,
                numerator: 0,
                denominator: 1,
            },
        };
        let mut frame = frame_result(0, leaf, None);
        frame.secondary_mixes = MixBankFrame {
            frame: 0,
            mixes: vec![mix_two_frame, overlay_frame],
        };

        let composed = block_on(runtime.render_mix_texture(
            playback.registry(),
            &BTreeMap::new(),
            &plan,
            &BTreeMap::new(),
            &frame,
            green.texture(),
            mix_two,
            &mut Vec::new(),
            NativeFeedFrames::default(),
        ))
        .unwrap();
        let picture = block_on(runtime.diagnostic_readback(&composed)).unwrap();
        let pixel = rgba16f_pixel(&picture.bytes, 4, 0, 0);
        assert!(
            pixel[2] > 0.5 && pixel[0] < 0.1 && pixel[1] < 0.1,
            "the mix overlay draws the other mix's blue Program: {pixel:?}"
        );

        // A half-faded overlay blends the blue Program over the red base.
        let mut dimmed = mix_two_frame;
        dimmed.overlays[0].as_mut().unwrap().opacity = 128;
        frame.secondary_mixes.mixes[0] = dimmed;
        let blended = block_on(runtime.render_mix_texture(
            playback.registry(),
            &BTreeMap::new(),
            &plan,
            &BTreeMap::new(),
            &frame,
            green.texture(),
            mix_two,
            &mut Vec::new(),
            NativeFeedFrames::default(),
        ))
        .unwrap();
        let blended = block_on(runtime.diagnostic_readback(&blended)).unwrap();
        let pixel = rgba16f_pixel(&blended.bytes, 4, 0, 0);
        assert!(
            pixel[0] > 0.1 && pixel[2] > 0.1,
            "the half-opacity overlay blends red and blue: {pixel:?}"
        );

        // A T-bar at half travel composes half of each Program source.
        let mut scrubbed = mix_two_frame;
        scrubbed.secondary = Some(MixLayer::Input(overlay_leaf));
        scrubbed.transition_kind = Some(fm_switcher::TransitionKind::Fade);
        scrubbed.mix_numerator = 5_000;
        scrubbed.mix_denominator = 10_000;
        scrubbed.overlays = [None; OVERLAY_CHANNEL_COUNT];
        frame.secondary_mixes.mixes[0] = scrubbed;
        let t_bar = block_on(runtime.render_mix_texture(
            playback.registry(),
            &BTreeMap::new(),
            &plan,
            &BTreeMap::new(),
            &frame,
            green.texture(),
            mix_two,
            &mut Vec::new(),
            NativeFeedFrames::default(),
        ))
        .unwrap();
        let t_bar = block_on(runtime.diagnostic_readback(&t_bar)).unwrap();
        let pixel = rgba16f_pixel(&t_bar.bytes, 4, 0, 0);
        assert!(
            pixel[0] > 0.1 && pixel[2] > 0.1,
            "the half-travelled mix T-bar blends both Program sources: {pixel:?}"
        );

        // Fade-to-Black inside Mix 2 covers its background and overlay.
        let mut faded = mix_two_frame;
        faded.fade_to_black =
            fm_switcher::FadeToBlackController::settled(fm_switcher::FadeToBlackTarget::Black)
                .frame();
        frame.secondary_mixes.mixes[0] = faded;
        let black = block_on(runtime.render_mix_texture(
            playback.registry(),
            &BTreeMap::new(),
            &plan,
            &BTreeMap::new(),
            &frame,
            green.texture(),
            mix_two,
            &mut Vec::new(),
            NativeFeedFrames::default(),
        ))
        .unwrap();
        let black = block_on(runtime.diagnostic_readback(&black)).unwrap();
        let pixel = rgba16f_pixel(&black.bytes, 4, 0, 0);
        assert!(
            pixel[0] < 0.01 && pixel[1] < 0.01 && pixel[2] < 0.01,
            "Mix 2's Fade-to-Black blackens its composed picture: {pixel:?}"
        );
    }

    #[test]
    fn native_alias_mask_and_opacity_apply_to_direct_and_scene_pictures() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(89).unwrap());
        let leaf = input(1);
        let alias = input(2);
        let scene_input = input(3);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::RetainedFrame {
                    input: leaf,
                    frame: split_retained_frame(
                        clock_domain,
                        [255, 0, 0, 255],
                        [0, 0, 255, 255],
                        4,
                        2,
                    ),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, leaf);
        project.add_input(Input {
            id: alias,
            name: "masked alias".into(),
            kind: InputKind::Alias {
                target: leaf,
                crop: None,
                effects: Vec::new(),
                opacity: 128,
                mask: Some(fm_model::RectMask::new(0, 0, 2, 2)),
            },
            required_capabilities: Vec::new(),
        });
        add_scene_input(&mut project, scene_input, scene(10), None);
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(alias), 0)],
        );
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        for program in [alias, scene_input] {
            let frame = runtime
                .render_project_frame_result_blocking(
                    playback.registry(),
                    &plan,
                    &frame_result(0, program, None),
                )
                .unwrap();
            let frame = block_on(runtime.diagnostic_readback(&frame)).unwrap();
            let masked = rgba16f_pixel(&frame.bytes, 4, 3, 0);
            assert!(
                masked[0] < 0.1 && masked[1] < 0.1 && masked[2] < 0.1,
                "the alias mask hides the right half of {program}: {masked:?}"
            );
            let half = rgba16f_pixel(&frame.bytes, 4, 0, 0);
            assert!(
                (0.2..0.45).contains(&half[0]) && half[1] < 0.1 && half[2] < 0.1,
                "the alias opacity halves the red left half of {program}: {half:?}"
            );
        }
    }

    #[test]
    fn native_frozen_live_inputs_hold_their_picture() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(86).unwrap());
        let source = input(1);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::LiveFrame {
                    input: source,
                    frame: live_solid_frame(clock_domain, 0, 0, [255, 0, 0, 255], 2, 2),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut playback = playback;
        let mut project = native_plan_project(2, 2);
        add_leaf(&mut project, source);
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let read = |playback: &NativeSourcePlayback| {
            let frame = runtime
                .render_project_frame_result_blocking(
                    playback.registry(),
                    &plan,
                    &frame_result(0, source, None),
                )
                .unwrap();
            rgba16f_components(&block_on(runtime.diagnostic_readback(&frame)).unwrap().bytes)
        };

        let seeded = read(&playback);
        assert!(seeded[0] > 0.5 && seeded[2] < 0.1, "the live seed is red");
        playback.set_input_freeze(source, true, ClockTime::ZERO);
        runtime
            .ingest_live_video_frame_blocking(
                &mut playback,
                source,
                live_solid_frame(clock_domain, 1, 1_000_000_000, [0, 0, 255, 255], 2, 2),
            )
            .unwrap();
        let held = read(&playback);
        assert!(
            held[0] > 0.5 && held[2] < 0.1,
            "a frozen live input ignores the next picture"
        );

        playback.set_input_freeze(source, false, ClockTime::ZERO);
        runtime
            .ingest_live_video_frame_blocking(
                &mut playback,
                source,
                live_solid_frame(clock_domain, 2, 2_000_000_000, [0, 0, 255, 255], 2, 2),
            )
            .unwrap();
        let resumed = read(&playback);
        assert!(
            resumed[2] > 0.5 && resumed[0] < 0.1,
            "resuming shows the newest live picture"
        );
    }

    #[test]
    fn native_frozen_input_capture_reads_back_the_latched_picture() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(87).unwrap());
        let source = input(1);
        let mut playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::LiveFrame {
                    input: source,
                    frame: live_solid_frame(clock_domain, 0, 0, [255, 0, 0, 255], 2, 2),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        playback.set_input_freeze(source, true, ClockTime::ZERO);
        runtime
            .ingest_live_video_frame_blocking(
                &mut playback,
                source,
                live_solid_frame(clock_domain, 1, 1_000_000_000, [0, 0, 255, 255], 2, 2),
            )
            .unwrap();

        let still = runtime
            .capture_frozen_still_blocking(&playback, source)
            .unwrap()
            .expect("a frozen input has a latched picture");
        assert_eq!((still.width, still.height), (2, 2));
        assert!(still.png.starts_with(&fm_video::PNG_SIGNATURE), "not a PNG");
        let width = u32::from_be_bytes(still.png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(still.png[20..24].try_into().unwrap());
        assert_eq!((width, height), (2, 2));

        playback.set_input_freeze(source, false, ClockTime::ZERO);
        assert!(
            runtime
                .capture_frozen_still_blocking(&playback, source)
                .unwrap()
                .is_none(),
            "an unfrozen input has no still"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // alias, feed, crop, and cycle routes in one contract
    fn native_project_plan_routes_aliases_and_draws_feeds_black() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_leaf(&mut project, input(2));
        project.add_input(Input {
            id: input(3),
            name: "alias".into(),
            kind: InputKind::Alias {
                target: input(1),
                crop: None,
                effects: Vec::new(),
                opacity: u8::MAX,
                mask: None,
            },
            required_capabilities: Vec::new(),
        });
        project.add_input(Input {
            id: input(4),
            name: "feed".into(),
            kind: InputKind::MixFeed(fm_model::MixFeed::Program),
            required_capabilities: Vec::new(),
        });

        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        assert_eq!(
            plan.video_route(input(3)),
            Some(NativeVideoRoute::Leaf(input(1)))
        );
        let Some(NativeVideoRoute::Scene(black)) = plan.video_route(input(4)) else {
            panic!("a feed routes to the synthetic black scene");
        };
        assert!(plan.scenes.iter().any(|scene| {
            scene.id == black && scene.sources.is_empty() && scene.layer_tokens.is_empty()
        }));

        // Scene layers naming the alias and the feed compile to the concrete
        // leaf and the black scene.
        let layered_scene = scene(10);
        add_scene_input(&mut project, input(5), layered_scene, None);
        add_scene(
            &mut project,
            layered_scene,
            vec![
                layer(SourceRef::Input(input(3)), 0),
                layer(SourceRef::Input(input(4)), 1),
            ],
        );
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let scene_plan = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == layered_scene)
            .unwrap();
        assert!(
            scene_plan
                .sources
                .iter()
                .any(|(_, source)| *source == NativeSceneSource::Leaf(input(1)))
        );
        assert!(scene_plan.sources.iter().any(|(_, source)| {
            *source
                == NativeSceneSource::Feed {
                    input: input(4),
                    feed: fm_model::MixFeed::Program,
                }
        }));
        assert_eq!(scene_plan.black_scene, Some(black));

        // A cropped alias keeps its concrete route and carries its crop.
        let mut cropped = native_plan_project(4, 2);
        add_leaf(&mut cropped, input(1));
        cropped.add_input(Input {
            id: input(3),
            name: "cropped".into(),
            kind: InputKind::Alias {
                target: input(1),
                crop: Some(fm_model::CropRect::new(0, 0, 2, 1)),
                effects: Vec::new(),
                opacity: u8::MAX,
                mask: None,
            },
            required_capabilities: Vec::new(),
        });
        let plan = NativeProjectPlan::compile(&cropped, NativeProjectLimits::default()).unwrap();
        assert_eq!(
            plan.video_route(input(3)),
            Some(NativeVideoRoute::Leaf(input(1)))
        );
        assert_eq!(
            plan.alias_crop_rect(input(3)),
            Some(fm_model::CropRect::new(0, 0, 2, 1))
        );

        // An alias cycle is refused rather than followed forever.
        let mut cyclic = native_plan_project(4, 2);
        cyclic.add_input(Input {
            id: input(1),
            name: "a".into(),
            kind: InputKind::Alias {
                target: input(2),
                crop: None,
                effects: Vec::new(),
                opacity: u8::MAX,
                mask: None,
            },
            required_capabilities: Vec::new(),
        });
        cyclic.add_input(Input {
            id: input(2),
            name: "b".into(),
            kind: InputKind::Alias {
                target: input(1),
                crop: None,
                effects: Vec::new(),
                opacity: u8::MAX,
                mask: None,
            },
            required_capabilities: Vec::new(),
        });
        assert!(matches!(
            NativeProjectPlan::compile(&cyclic, NativeProjectLimits::default()),
            Err(NativeProjectPlanError::AliasCycle { .. })
        ));
    }

    #[test]
    fn native_project_plan_preserves_output_order_routing_and_exact_target_charge() {
        let clean = output(10);
        let dirty = output(11);
        let overlay_source = input(3);
        let mut project = native_plan_project(4, 2);
        for source in [input(1), input(2), overlay_source] {
            add_leaf(&mut project, source);
        }
        add_output(&mut project, clean);
        add_output(&mut project, dirty);

        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();

        assert_eq!(plan.output_ids(), &[clean, dirty]);
        assert_eq!(plan.peak_rgba16f_targets(), 6);
        assert_eq!(plan.transient_rgba16f_bytes(), 6 * 4 * 2 * 8);
        assert_eq!(
            NativeProjectPlan::compile(
                &project,
                NativeProjectLimits {
                    max_transient_rgba16f_bytes: 383,
                    ..NativeProjectLimits::default()
                },
            ),
            Err(NativeProjectPlanError::TransientBytesExceeded {
                required: 384,
                maximum: 383,
            })
        );

        let channel = fm_switcher::OverlayChannelId::new(1).unwrap();
        let mut switcher =
            SwitcherState::new(vec![input(1), input(2), overlay_source], input(1), input(2))
                .unwrap();
        switcher.take_overlay(channel, overlay_source).unwrap();
        let _ = switcher.set_overlay_output_inclusion(channel, dirty, true);
        let mut frame = frame_result(0, input(1), None);
        frame.overlays = switcher.overlays().clone();

        assert_eq!(NativeProjectPlan::program_overlays(&frame, clean), []);
        assert_eq!(
            NativeProjectPlan::program_overlays(&frame, dirty),
            vec![NativeProgramOverlay {
                source: NativeOverlaySource::Input(overlay_source),
                opacity: u8::MAX,
                position: OverlayPositionPreset::FullFrame,
                border: OverlayBorderPreset::None,
                motion: None,
            }]
        );
    }

    #[test]
    fn native_project_plan_orders_nested_shared_scenes_dependency_first() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(20), Some(input(1)));
        add_scene_input(&mut project, input(3), scene(30), Some(input(1)));
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(input(1)), 0)],
        );
        add_scene(
            &mut project,
            scene(20),
            vec![layer(SourceRef::Scene(scene(10)), 0)],
        );
        add_scene(
            &mut project,
            scene(30),
            vec![
                layer(SourceRef::Scene(scene(10)), 0),
                layer(SourceRef::Scene(scene(10)), 1),
            ],
        );

        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();

        assert_eq!(
            plan.scene_order().collect::<Vec<_>>(),
            vec![scene(10), scene(20), scene(30)]
        );
        assert_eq!(plan.active_layer_count(), 4);
        assert_eq!(plan.peak_rgba16f_targets(), 7);
        assert_eq!(plan.transient_rgba16f_bytes(), 7 * 4 * 2 * 8);
        assert_eq!(
            NativeProjectPlan::compile(
                &project,
                NativeProjectLimits {
                    max_transient_rgba16f_bytes: 447,
                    ..NativeProjectLimits::default()
                }
            ),
            Err(NativeProjectPlanError::TransientBytesExceeded {
                required: 448,
                maximum: 447,
            })
        );
        let primary_only = plan.scene_execution(&[input(2), input(2)]).unwrap();
        assert_eq!(
            primary_only.required,
            BTreeSet::from([scene(10), scene(20)])
        );
        assert!(!primary_only.required.contains(&scene(30)));
    }

    /// SW-018: the native GPU scene plan consumes the authored scene
    /// flatten mode. An exact full-frame transparent single-layer nested
    /// scene is hoisted in the static plan under Auto (using its layer's
    /// source token and no child render dependency), while Precompose keeps
    /// the child scene output intermediate and its dependency.
    #[test]
    fn native_project_plan_consumes_authored_scene_flatten_mode() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), None);
        project.add_scene(ModelScene {
            id: scene(20),
            name: "Nested".into(),
            background: ModelRgba8::new(0, 0, 0, 0),
            layers: vec![layer(SourceRef::Input(input(1)), 0)],
            animation: fm_model::SceneAnimation::default(),
        });
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Scene(scene(20)), 0)],
        );
        let frame = frame_result(0, input(2), None);

        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let parent = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        let child = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(20))
            .unwrap();
        assert_eq!(parent.flatten_mode, fm_model::SceneFlattenMode::Auto);
        assert_eq!(parent.hoisted_layers, 1);
        assert_eq!(parent.hoisted_scenes, BTreeSet::from([scene(20)]));
        assert_eq!(
            parent.composition.layers()[0].source(),
            child.layer_tokens[0]
        );
        assert_eq!(parent.plain_composition.layers()[0].source(), child.output);
        assert!(parent.flatten_sources.iter().any(|(token, source)| {
            *token == child.layer_tokens[0] && *source == NativeSceneSource::Leaf(input(1))
        }));
        assert!(parent.flatten_dependencies.is_empty());
        let execution = plan.scene_execution_for_frame(&[input(2)], &frame).unwrap();
        assert_eq!(execution.required, BTreeSet::from([scene(10)]));
        assert_eq!(
            execution.dependencies.get(&scene(10)).map(Vec::as_slice),
            Some([].as_slice())
        );
        // The conservative closure still carries the fallback dependency,
        // so a posed or graded scene always has its planned child texture.
        let fallback = plan.scene_execution(&[input(2)]).unwrap();
        assert!(fallback.required.contains(&scene(20)));

        project
            .set_scene_flatten_mode(scene(20), fm_model::SceneFlattenMode::Precompose)
            .unwrap();
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let parent = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        let child = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(20))
            .unwrap();
        assert_eq!(child.flatten_mode, fm_model::SceneFlattenMode::Precompose);
        assert_eq!(parent.hoisted_layers, 0);
        assert!(parent.hoisted_scenes.is_empty());
        assert_eq!(parent.composition.layers()[0].source(), child.output);
        assert_eq!(parent.flatten_dependencies, vec![scene(20)]);
        let execution = plan.scene_execution_for_frame(&[input(2)], &frame).unwrap();
        assert_eq!(execution.required, BTreeSet::from([scene(10), scene(20)]));
    }

    /// SW-018: a live flatten-mode edit re-plans the native scene plan:
    /// Precompose keeps the child output and its render dependency, and
    /// Auto hoists the exact child layer again.
    #[test]
    fn native_project_plan_follows_live_scene_flatten_modes() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), None);
        project.add_scene(ModelScene {
            id: scene(20),
            name: "Nested".into(),
            background: ModelRgba8::new(0, 0, 0, 0),
            layers: vec![layer(SourceRef::Input(input(1)), 0)],
            animation: fm_model::SceneAnimation::default(),
        });
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Scene(scene(20)), 0)],
        );
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        assert_eq!(
            plan.scenes
                .iter()
                .find(|candidate| candidate.id == scene(10))
                .unwrap()
                .hoisted_layers,
            1
        );
        assert!(!plan.refresh_scene_flatten_modes(|_| fm_model::SceneFlattenMode::Auto));
        assert!(plan.refresh_scene_flatten_modes(|id| {
            if id == scene(20) {
                fm_model::SceneFlattenMode::Precompose
            } else {
                fm_model::SceneFlattenMode::Auto
            }
        }));
        let frame = frame_result(0, input(2), None);
        let parent = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        let child = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(20))
            .unwrap();
        assert_eq!(child.flatten_mode, fm_model::SceneFlattenMode::Precompose);
        assert_eq!(parent.hoisted_layers, 0);
        assert!(parent.hoisted_scenes.is_empty());
        assert_eq!(parent.composition.layers()[0].source(), child.output);
        assert_eq!(parent.flatten_dependencies, vec![scene(20)]);
        assert_eq!(
            plan.scene_execution_for_frame(&[input(2)], &frame)
                .unwrap()
                .required,
            BTreeSet::from([scene(10), scene(20)])
        );

        assert!(plan.refresh_scene_flatten_modes(|_| fm_model::SceneFlattenMode::Auto));
        let parent = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        let child = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(20))
            .unwrap();
        assert_eq!(child.flatten_mode, fm_model::SceneFlattenMode::Auto);
        assert_eq!(parent.hoisted_layers, 1);
        assert_eq!(
            parent.composition.layers()[0].source(),
            child.layer_tokens[0]
        );
        assert_eq!(
            plan.scene_execution_for_frame(&[input(2)], &frame)
                .unwrap()
                .required,
            BTreeSet::from([scene(10)])
        );
    }

    /// SW-018: a hoisted child that has to recompile this frame (a layer
    /// grade) makes its parent draw the unflattened composition and require
    /// the child render, then returns to the flattened plan once ungraded.
    #[test]
    fn native_project_plan_falls_back_when_a_hoisted_child_recompiles() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), None);
        let child_layer = layer(SourceRef::Input(input(1)), 0);
        let child_layer_id = child_layer.id;
        project.add_scene(ModelScene {
            id: scene(20),
            name: "Nested".into(),
            background: ModelRgba8::new(0, 0, 0, 0),
            layers: vec![child_layer],
            animation: fm_model::SceneAnimation::default(),
        });
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Scene(scene(20)), 0)],
        );
        let frame = frame_result(0, input(2), None);
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let (child_token, child_output, parent_flatten_sources, parent_sources) = {
            let parent = plan
                .scenes
                .iter()
                .find(|candidate| candidate.id == scene(10))
                .unwrap();
            let child = plan
                .scenes
                .iter()
                .find(|candidate| candidate.id == scene(20))
                .unwrap();
            let no_layers = BTreeMap::new();
            let no_inputs = BTreeMap::new();
            let no_grades = NativeSceneGrades {
                layers: &no_layers,
                scene_inputs: &no_inputs,
            };
            let (composition, bindings) = plan.frame_scene_draw(parent, &frame, 4, 2, no_grades);
            assert!(matches!(composition, std::borrow::Cow::Borrowed(_)));
            assert_eq!(composition.layers()[0].source(), child.layer_tokens[0]);
            assert_eq!(bindings, parent.flatten_sources.as_slice());
            (
                child.layer_tokens[0],
                child.output,
                parent.flatten_sources.clone(),
                parent.sources.clone(),
            )
        };
        assert_ne!(child_token, child_output);

        let grade = Arc::new(
            fm_grade::CompiledGrade::new(
                &fm_grade::Grade {
                    exposure_millistops: 500,
                    ..fm_grade::Grade::IDENTITY
                },
                None,
            )
            .unwrap(),
        );
        let layers = BTreeMap::from([(SceneLayerRef::new(scene(20), child_layer_id), grade)]);
        plan.set_grades(NativeProjectGrades {
            revision: Some(1),
            layers,
            ..NativeProjectGrades::default()
        });
        let execution = plan.scene_execution_for_frame(&[input(2)], &frame).unwrap();
        assert_eq!(execution.required, BTreeSet::from([scene(10), scene(20)]));
        assert_eq!(
            execution.dependencies.get(&scene(10)).map(Vec::as_slice),
            Some([scene(20)].as_slice())
        );
        let parent = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        let child = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(20))
            .unwrap();
        let grades = NativeSceneGrades {
            layers: &plan.grades.layers,
            scene_inputs: &plan.grades.scene_inputs,
        };
        let (composition, bindings) = plan.frame_scene_draw(parent, &frame, 4, 2, grades);
        assert!(matches!(composition, std::borrow::Cow::Borrowed(_)));
        assert_eq!(composition.layers()[0].source(), child_output);
        assert_eq!(bindings, parent_sources.as_slice());
        assert_eq!(parent.flatten_sources, parent_flatten_sources);
        let (child_composition, _) = plan.frame_scene_draw(child, &frame, 4, 2, grades);
        assert!(matches!(child_composition, std::borrow::Cow::Owned(_)));
        assert!(child_composition.layers()[0].layer_grade().is_some());
    }

    /// SW-018: a live edit of a hoisted nested scene invalidates its
    /// parent's flattened plan so the next frame reads the refreshed child
    /// output instead of the stale hoisted copy.
    #[test]
    fn refreshed_hoisted_child_invalidates_the_parent_flatten_plan() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), None);
        project.add_scene(ModelScene {
            id: scene(20),
            name: "Nested".into(),
            background: ModelRgba8::new(0, 0, 0, 0),
            layers: vec![layer(SourceRef::Input(input(1)), 0)],
            animation: fm_model::SceneAnimation::default(),
        });
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Scene(scene(20)), 0)],
        );
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let parent = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        assert_eq!(parent.hoisted_layers, 1);
        let mut moved = project.scene(scene(20)).unwrap().clone();
        moved.layers[0].geometry = LayerGeometry::new(1, 1, 2, 1, Rotation::Deg0);
        let moved = Arc::new(moved);
        assert!(plan.refresh_scene_models(|scene_id| {
            (scene_id == scene(20)).then(|| Arc::clone(&moved))
        }));
        let parent = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        let child = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(20))
            .unwrap();
        assert_eq!(parent.hoisted_layers, 0);
        assert!(parent.hoisted_scenes.is_empty());
        assert_eq!(parent.composition.layers()[0].source(), child.output);
        assert!(parent.flatten_sources.iter().any(|(token, source)| {
            *token == child.output && *source == NativeSceneSource::Scene(scene(20))
        }));
        let frame = frame_result(0, input(2), None);
        let execution = plan.scene_execution_for_frame(&[input(2)], &frame).unwrap();
        assert_eq!(execution.required, BTreeSet::from([scene(10), scene(20)]));
    }

    #[test]
    fn native_project_plan_accounts_for_three_independent_stinger_scene_roots() {
        let mut project = native_plan_project(4, 2);
        for (input_id, scene_id) in [
            (input(1), scene(10)),
            (input(2), scene(20)),
            (input(3), scene(30)),
        ] {
            add_scene_input(&mut project, input_id, scene_id, None);
            add_scene(&mut project, scene_id, Vec::new());
        }
        project.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(1).unwrap(),
            input(3),
            true,
            1,
            fm_model::StingerAudioPolicy::Muted,
            fm_model::StingerMissingMediaFallback::Cut,
        ));

        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();

        assert_eq!(plan.peak_rgba16f_targets(), 7);
        assert_eq!(plan.transient_rgba16f_bytes(), 7 * 4 * 2 * 8);
        let execution = plan
            .scene_execution(&[input(1), input(2), input(3)])
            .unwrap();
        assert_eq!(
            execution.required,
            BTreeSet::from([scene(10), scene(20), scene(30)])
        );
    }

    #[test]
    fn native_project_plan_source_tokens_do_not_narrow_high_u128_ids() {
        let low = input(7);
        let high = input((1_u128 << 64) + 7);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, low);
        add_leaf(&mut project, high);
        add_scene_input(&mut project, input(3), scene(10), Some(low));
        add_scene(
            &mut project,
            scene(10),
            vec![
                layer(SourceRef::Input(low), 0),
                layer(SourceRef::Input(high), 1),
            ],
        );

        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let sources = &plan.scenes[0].sources;

        assert_eq!(sources.len(), 2);
        assert!(
            sources
                .iter()
                .any(|(_, source)| *source == NativeSceneSource::Leaf(low))
        );
        assert!(
            sources
                .iter()
                .any(|(_, source)| *source == NativeSceneSource::Leaf(high))
        );
        assert_ne!(sources[0].0, sources[1].0);
        assert_eq!(plan.video_route(low), Some(NativeVideoRoute::Leaf(low)));
        assert_eq!(plan.video_route(high), Some(NativeVideoRoute::Leaf(high)));
    }

    /// SW-019: a frame of a scene with graded layers recompiles the scene
    /// with each layer's grade (the static plan stays ungraded); grades of
    /// other scenes leave it on the static plan.
    #[test]
    fn scene_frames_carry_their_layer_grades() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), None);
        let (left, right) = (
            layer(SourceRef::Input(input(1)), 0),
            layer(SourceRef::Input(input(1)), 1),
        );
        let right_id = right.id;
        add_scene(&mut project, scene(10), vec![left, right]);
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let scene_plan = &plan.scenes[0];
        assert!(
            scene_plan
                .composition
                .layers()
                .iter()
                .all(|layer| layer.layer_grade().is_none())
        );
        let frame = frame_result(0, input(2), None);
        let grade = Arc::new(
            fm_grade::CompiledGrade::new(
                &fm_grade::Grade {
                    exposure_millistops: -500,
                    ..fm_grade::Grade::IDENTITY
                },
                None,
            )
            .unwrap(),
        );

        let no_inputs = BTreeMap::new();
        let grades = |layers| NativeSceneGrades {
            layers,
            scene_inputs: &no_inputs,
        };
        let no_layers = BTreeMap::new();
        let ungraded = scene_plan.frame_composition(&frame, 4, 2, grades(&no_layers));
        assert!(matches!(ungraded, std::borrow::Cow::Borrowed(_)));
        let elsewhere =
            BTreeMap::from([(SceneLayerRef::new(scene(11), right_id), Arc::clone(&grade))]);
        let ungraded = scene_plan.frame_composition(&frame, 4, 2, grades(&elsewhere));
        assert!(matches!(ungraded, std::borrow::Cow::Borrowed(_)));

        let layer_grades =
            BTreeMap::from([(SceneLayerRef::new(scene(10), right_id), Arc::clone(&grade))]);
        let recompiled = scene_plan.frame_composition(&frame, 4, 2, grades(&layer_grades));
        assert!(matches!(recompiled, std::borrow::Cow::Owned(_)));
        let layers = recompiled.layers();
        assert_eq!(layers.len(), 2);
        assert!(layers[0].layer_grade().is_none());
        assert!(Arc::ptr_eq(layers[1].layer_grade().unwrap(), &grade));
        assert!(layers[1].grade().is_none());
    }

    /// SW-019: a layer drawing a nested scene through a graded Scene input
    /// carries that input's grade (then its own layer grade); a layer
    /// naming the scene directly does not, and the plan keeps only Scene
    /// inputs' compiled grades for its layers.
    #[test]
    fn scene_layers_drawing_a_scene_input_carry_its_grade() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), None);
        add_scene_input(&mut project, input(3), scene(11), None);
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(input(1)), 0)],
        );
        let (through_input, direct) = (
            layer(SourceRef::Input(input(2)), 0),
            layer(SourceRef::Scene(scene(10)), 1),
        );
        let through_id = through_input.id;
        add_scene(&mut project, scene(11), vec![through_input, direct]);
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let compiled = |millistops| {
            Arc::new(
                fm_grade::CompiledGrade::new(
                    &fm_grade::Grade {
                        exposure_millistops: millistops,
                        ..fm_grade::Grade::IDENTITY
                    },
                    None,
                )
                .unwrap(),
            )
        };
        let (scene_grade, leaf_grade, layer_grade) = (compiled(-500), compiled(700), compiled(300));
        plan.set_grades(NativeProjectGrades {
            revision: Some(1),
            scene_inputs: BTreeMap::from([
                (input(1), Arc::clone(&leaf_grade)),
                (input(2), Arc::clone(&scene_grade)),
            ]),
            layers: BTreeMap::from([(
                SceneLayerRef::new(scene(11), through_id),
                Arc::clone(&layer_grade),
            )]),
            ..NativeProjectGrades::default()
        });
        // The leaf's grade is applied to its frame, never as a layer grade.
        assert_eq!(
            plan.grades.scene_inputs.keys().copied().collect::<Vec<_>>(),
            [input(2)]
        );
        let outer = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(11))
            .unwrap();
        let frame = frame_result(0, input(3), None);
        let composition = outer.frame_composition(
            &frame,
            4,
            2,
            NativeSceneGrades {
                layers: &plan.grades.layers,
                scene_inputs: &plan.grades.scene_inputs,
            },
        );
        assert!(matches!(composition, std::borrow::Cow::Owned(_)));
        let layers = composition.layers();
        assert!(Arc::ptr_eq(layers[0].grade().unwrap(), &scene_grade));
        assert!(Arc::ptr_eq(layers[0].layer_grade().unwrap(), &layer_grade));
        assert!(layers[1].grade().is_none() && layers[1].layer_grade().is_none());
        // The nested scene itself (a leaf layer) stays on its static plan.
        let inner = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        let composition = inner.frame_composition(
            &frame,
            4,
            2,
            NativeSceneGrades {
                layers: &plan.grades.layers,
                scene_inputs: &plan.grades.scene_inputs,
            },
        );
        assert!(matches!(composition, std::borrow::Cow::Borrowed(_)));
    }

    /// SW-006: a live edit adding a layer that draws a leaf input the scene
    /// was not planned with binds that input on the next refresh (every
    /// leaf plays for the whole run), while a layer drawing a nested scene
    /// the plan never ordered stays undrawn until the next start; every
    /// other layer of the scene still follows the live edits.
    #[test]
    #[allow(clippy::too_many_lines)] // one live edit sequence
    fn refreshed_scene_models_bind_new_leaf_sources_and_keep_following_edits() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_leaf(&mut project, input(5));
        add_scene_input(&mut project, input(2), scene(10), None);
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(input(1)), 0)],
        );
        // Scene 30 is shown by no Scene input, so the plan never orders it.
        add_scene(&mut project, scene(30), Vec::new());
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let planned_tokens = |plan: &NativeProjectPlan| {
            plan.scenes
                .iter()
                .flat_map(|scene| {
                    scene
                        .sources
                        .iter()
                        .map(|(token, _)| *token)
                        .chain([scene.output])
                })
                .collect::<Vec<_>>()
        };
        let before = planned_tokens(&plan);
        let mut model = project.scene(scene(10)).unwrap().clone();
        // An added layer drawing input 5, which the plan did not draw, one
        // drawing the unplanned scene 30, and the planned layer moved.
        let mut added = layer(SourceRef::Input(input(5)), 1);
        added.geometry = LayerGeometry::new(1, 1, 2, 1, Rotation::Deg0);
        model.layers.push(added);
        model.layers.push(layer(SourceRef::Scene(scene(30)), 2));
        model.layers[0].geometry = LayerGeometry::new(1, 0, 3, 2, Rotation::Deg0);
        let current = Arc::new(model);
        assert!(plan.refresh_scene_models(|_| Some(Arc::clone(&current))));
        let planned = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        let layers = planned.composition.layers();
        assert_eq!(layers.len(), 2, "the new leaf is drawn, the new scene not");
        assert_eq!(
            layers[0].transform(),
            Transform::new(1, 0, 3, 2, CompositorRotation::Deg0)
        );
        assert_eq!(
            layers[1].transform(),
            Transform::new(1, 1, 2, 1, CompositorRotation::Deg0)
        );
        // Input 5 is bound to a token no other source or scene output uses.
        let bound = planned
            .sources
            .iter()
            .find(|(_, source)| *source == NativeSceneSource::Leaf(input(5)))
            .map(|(token, _)| *token)
            .unwrap();
        assert!(!before.contains(&bound));
        assert_eq!(planned.layer_tokens[1], bound);
        assert!(!planned.model.layers[2].enabled);
        assert!(
            !planned
                .sources
                .iter()
                .any(|(_, source)| *source == NativeSceneSource::Scene(scene(30)))
        );
        // A posed or graded frame recompiles from the drawn model, never
        // drawing the unplanned scene with another source's token.
        let frame = frame_result(0, input(2), None);
        let composition = planned.frame_composition(
            &frame,
            4,
            2,
            NativeSceneGrades {
                layers: &BTreeMap::from([(
                    SceneLayerRef::new(scene(10), current.layers[0].id),
                    Arc::new(
                        fm_grade::CompiledGrade::new(
                            &fm_grade::Grade {
                                exposure_millistops: 100,
                                ..fm_grade::Grade::IDENTITY
                            },
                            None,
                        )
                        .unwrap(),
                    ),
                )]),
                scene_inputs: &BTreeMap::new(),
            },
        );
        assert_eq!(composition.layers().len(), 2);
        // The same engine model again changes nothing.
        assert!(!plan.refresh_scene_models(|_| Some(Arc::clone(&current))));
        // A later edit of the planned layer is followed, and removing the
        // added layer releases its source.
        let mut moved = (*current).clone();
        moved.layers[0].geometry = LayerGeometry::new(0, 1, 2, 1, Rotation::Deg0);
        moved.layers.remove(1);
        let moved = Arc::new(moved);
        assert!(plan.refresh_scene_models(|_| Some(Arc::clone(&moved))));
        let planned = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        assert_eq!(
            planned.composition.layers()[0].transform(),
            Transform::new(0, 1, 2, 1, CompositorRotation::Deg0)
        );
        assert_eq!(planned.composition.layers().len(), 1);
        assert!(
            !planned
                .sources
                .iter()
                .any(|(_, source)| *source == NativeSceneSource::Leaf(input(5)))
        );
    }

    /// SW-006: a live edit is rechecked against the plan's active-layer
    /// bound; a scene that would exceed it keeps its last composition
    /// until an edit brings it back within the bound.
    #[test]
    fn refreshed_scene_models_recheck_the_active_layer_bound() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), None);
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(input(1)), 0)],
        );
        let mut plan = NativeProjectPlan::compile(
            &project,
            NativeProjectLimits {
                max_total_active_layers: 2,
                ..NativeProjectLimits::default()
            },
        )
        .unwrap();
        let base = project.scene(scene(10)).unwrap().clone();
        let with = |extra: usize| {
            let mut model = base.clone();
            for z in 0..extra {
                model
                    .layers
                    .push(layer(SourceRef::Input(input(1)), i32::try_from(z).unwrap()));
            }
            Arc::new(model)
        };
        let rebuilds = || SCENE_REFRESH_REBUILDS.with(std::cell::Cell::get);
        let over = with(2);
        let before = rebuilds();
        assert!(!plan.refresh_scene_models(|_| Some(Arc::clone(&over))));
        assert_eq!(plan.active_layer_count(), 1);
        assert_eq!(rebuilds(), before + 1);
        // The declined model is not rebuilt (nor rejected) again every
        // frame, whether the engine hands out the same or an equal model.
        for _ in 0..3 {
            assert!(!plan.refresh_scene_models(|_| Some(Arc::clone(&over))));
        }
        let equal = Arc::new((*over).clone());
        assert!(!plan.refresh_scene_models(|_| Some(Arc::clone(&equal))));
        assert_eq!(rebuilds(), before + 1);
        assert_eq!(plan.active_layer_count(), 1);
        // An edit back within the bound is applied.
        let within = with(1);
        assert!(plan.refresh_scene_models(|_| Some(Arc::clone(&within))));
        assert_eq!(plan.active_layer_count(), 2);
        assert_eq!(rebuilds(), before + 2);
        // Going over again after following is declined once more.
        assert!(!plan.refresh_scene_models(|_| Some(Arc::clone(&over))));
        assert!(!plan.refresh_scene_models(|_| Some(Arc::clone(&over))));
        assert_eq!(rebuilds(), before + 3);
        assert_eq!(plan.active_layer_count(), 2);
    }

    /// SW-006: a declined scene is re-evaluated once the other scenes'
    /// drawn layers free budget for it.
    #[test]
    fn declined_scene_models_are_rechecked_when_the_budget_frees() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), None);
        add_scene_input(&mut project, input(3), scene(20), None);
        let one = vec![layer(SourceRef::Input(input(1)), 0)];
        add_scene(&mut project, scene(10), one.clone());
        add_scene(&mut project, scene(20), one);
        let mut plan = NativeProjectPlan::compile(
            &project,
            NativeProjectLimits {
                max_total_active_layers: 3,
                ..NativeProjectLimits::default()
            },
        )
        .unwrap();
        let base10 = Arc::new(project.scene(scene(10)).unwrap().clone());
        let mut grown = (*base10).clone();
        grown.layers.push(layer(SourceRef::Input(input(1)), 1));
        grown.layers.push(layer(SourceRef::Input(input(1)), 2));
        let grown = Arc::new(grown);
        let mut emptied = project.scene(scene(20)).unwrap().clone();
        emptied.layers[0].enabled = false;
        let emptied = Arc::new(emptied);
        let base20 = Arc::new(project.scene(scene(20)).unwrap().clone());
        let rebuilds = || SCENE_REFRESH_REBUILDS.with(std::cell::Cell::get);
        let before = rebuilds();
        // Scene 10 grown to 3 layers alongside scene 20's one exceeds 3.
        let current = |grown: &Arc<fm_model::Scene>, other: &Arc<fm_model::Scene>| {
            let (grown, other) = (Arc::clone(grown), Arc::clone(other));
            move |id: SceneId| Some(Arc::clone(if id == scene(10) { &grown } else { &other }))
        };
        assert!(!plan.refresh_scene_models(current(&grown, &base20)));
        assert!(!plan.refresh_scene_models(current(&grown, &base20)));
        assert_eq!(rebuilds(), before + 1);
        assert_eq!(plan.active_layer_count(), 2);
        // Disabling scene 20's layer frees the budget: the declined model
        // is followed by the next refresh that sees the freed budget.
        assert!(plan.refresh_scene_models(current(&grown, &emptied)));
        plan.refresh_scene_models(current(&grown, &emptied));
        assert_eq!(plan.active_layer_count(), 3);
        assert!(!plan.refresh_scene_models(current(&grown, &emptied)));
    }

    #[test]
    fn native_project_plan_maps_scene_visual_model_exactly() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), Some(input(1)));
        project.add_scene(ModelScene {
            id: scene(10),
            name: "mapped".into(),
            background: ModelRgba8::new(12, 24, 36, 48),
            layers: vec![Layer {
                id: fm_model::LayerId::new(2).unwrap(),
                name: "mapped layer".into(),
                source: SourceRef::Input(input(1)),
                enabled: true,
                geometry: LayerGeometry::new(-7, 9, 3, 2, Rotation::Deg270),
                crop: Some(fm_model::CropRect::new(1, 0, 2, 2)),
                mask: Some(fm_model::RectMask::new(1, 0, 1, 2).inverted(true)),
                key: Some(fm_model::LayerKey::Luma(fm_model::LumaLayerKey {
                    low: 16,
                    high: 235,
                    softness: 8,
                    invert: true,
                    refinement: fm_model::KeyRefinement::NONE,
                })),
                effects: vec![
                    fm_model::LayerEffect::new("levels", vec![0, 200]),
                    fm_model::LayerEffect::new("flip", vec![1, 0]),
                ],
                opacity: 123,
                z_order: -4,
            }],
            animation: fm_model::SceneAnimation::default(),
        });

        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let composition = &plan.scenes[0].composition;
        let mapped = &composition.layers()[0];

        assert_eq!(
            composition.background(),
            CompositorRgba8::new(12, 24, 36, 48)
        );
        assert_eq!(mapped.z(), -4);
        assert_eq!(
            mapped.transform(),
            Transform::new(-7, 9, 3, 2, CompositorRotation::Deg270)
        );
        assert_eq!(
            mapped.crop(),
            Some(fm_compositor::CropRect::new(1, 0, 2, 2))
        );
        assert_eq!(
            mapped.mask(),
            Some(fm_compositor::RectMask::new(1, 0, 1, 2).inverted(true))
        );
        let expected_effects = vec![
            CompositorEffect::new("levels", vec![0, 200]),
            CompositorEffect::new("flip", vec![1, 0]),
        ];
        assert_eq!(mapped.effects(), expected_effects.as_slice());
        assert_eq!(
            mapped.key(),
            Some(fm_compositor::Key::Luma(
                fm_compositor::LumaKey::new(16, 8, true).with_high(235)
            ))
        );
        assert_eq!(mapped.opacity(), 123);
    }

    /// SW-008, Protocol 2.194: a key/fill layer binds its leaf or Scene key
    /// input as a source token and carries the key's channel and refinement;
    /// the nested scene renders before the scene it keys.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn native_project_plan_binds_key_fill_inputs_and_refinements() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_leaf(&mut project, input(4));
        // Input 2 shows scene 20 for the key; input 3 shows keyed scene 10.
        add_scene_input(&mut project, input(2), scene(20), None);
        add_scene_input(&mut project, input(3), scene(10), None);
        add_scene(&mut project, scene(20), Vec::new());
        let refinement = fm_model::KeyRefinement {
            clip_black: 10,
            clip_white: 240,
            choke: -2,
            edge_softness: 3,
            despill: fm_model::KeyDespill::Green { strength: 200 },
            light_wrap: 180,
            light_wrap_width: 5,
            garbage_matte: Some(fm_types::GarbageMatte::inset(100)),
        };
        let keyed = |id: u32, key_input: InputId| Layer {
            key: Some(fm_model::LayerKey::Fill(fm_model::FillLayerKey {
                channel: fm_model::KeyChannel::Alpha,
                refinement,
                ..fm_model::FillLayerKey::linear(key_input)
            })),
            id: fm_model::LayerId::new(id).unwrap(),
            ..layer(SourceRef::Input(input(1)), i32::try_from(id).unwrap())
        };
        add_scene(
            &mut project,
            scene(10),
            vec![keyed(1, input(4)), keyed(2, input(2))],
        );

        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        assert_eq!(
            plan.scene_order().collect::<Vec<_>>(),
            vec![scene(20), scene(10)]
        );
        let scene_plan = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        let key_token = scene_plan.key_tokens[0].unwrap();
        let scene_key_token = scene_plan.key_tokens[1].unwrap();
        assert!(
            scene_plan
                .sources
                .contains(&(key_token, NativeSceneSource::Leaf(input(4))))
        );
        assert!(
            scene_plan
                .sources
                .contains(&(scene_key_token, NativeSceneSource::Scene(scene(20))))
        );
        assert_eq!(
            scene_plan.scene_dependencies().collect::<Vec<_>>(),
            vec![scene(20)]
        );
        let layers = scene_plan.composition.layers();
        assert_eq!(layers.len(), 2);
        let fill = fm_model::FillLayerKey::linear(input(4));
        assert_eq!(
            layers[0].key_fill(),
            Some(
                fm_compositor::KeyFill::new(
                    key_token,
                    fm_compositor::LumaKey::new(fill.low, fill.softness, fill.invert)
                        .with_high(fill.high),
                )
                .with_channel(fm_compositor::KeyChannel::Alpha)
            )
        );
        assert_eq!(
            layers[0].key_refinement(),
            Some(
                fm_compositor::KeyRefinement::new()
                    .with_clip(10, 240)
                    .with_choke(-2)
                    .with_edge_softness(3)
                    .with_despill(fm_compositor::Despill::new(
                        fm_compositor::Backing::Green,
                        200
                    ))
                    .with_light_wrap(fm_compositor::LightWrap::new(180, 5))
                    .with_garbage_matte(fm_types::GarbageMatte::inset(100))
            )
        );
        let scene_fill = fm_model::FillLayerKey::linear(input(2));
        assert_eq!(
            layers[1].key_fill(),
            Some(
                fm_compositor::KeyFill::new(
                    scene_key_token,
                    fm_compositor::LumaKey::new(
                        scene_fill.low,
                        scene_fill.softness,
                        scene_fill.invert
                    )
                    .with_high(scene_fill.high),
                )
                .with_channel(fm_compositor::KeyChannel::Alpha)
            )
        );
        let execution = plan.scene_execution(&[input(3)]).unwrap();
        assert_eq!(execution.roots, [scene(10)].into());
        assert!(execution.required.contains(&scene(10)));
        assert!(execution.required.contains(&scene(20)));

        // A live key edit may bind the already-planned Scene key source; a
        // newly named nested scene stays undrawn until the next start.
        let mut updated = project
            .scenes()
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap()
            .clone();
        updated.layers[0].key = Some(fm_model::LayerKey::Fill(fm_model::FillLayerKey::linear(
            input(2),
        )));
        updated.layers[1].key = Some(fm_model::LayerKey::Fill(fm_model::FillLayerKey::linear(
            input(5),
        )));
        let updated = Arc::new(updated);
        let changed =
            plan.refresh_scene_models(|id| (id == scene(10)).then(|| Arc::clone(&updated)));
        assert!(changed);
        let refreshed = plan
            .scenes
            .iter()
            .find(|candidate| candidate.id == scene(10))
            .unwrap();
        assert_eq!(refreshed.key_tokens, vec![Some(scene_key_token), None]);
        let refreshed_layers = refreshed.composition.layers();
        assert_eq!(refreshed_layers.len(), 1);
        assert_eq!(
            refreshed_layers[0].key_fill().map(|fill| fill.key_source),
            Some(scene_key_token)
        );
    }

    #[test]
    fn native_project_plan_admits_mask_bounds_without_changing_resource_accounting() {
        let build = |mask| {
            let mut project = native_plan_project(4, 2);
            add_leaf(&mut project, input(1));
            add_scene_input(&mut project, input(2), scene(10), Some(input(1)));
            project.add_scene(ModelScene {
                id: scene(10),
                name: "mask admission".into(),
                background: ModelRgba8::OPAQUE_BLACK,
                layers: vec![Layer {
                    id: fm_model::LayerId::new(3).unwrap(),
                    name: "masked".into(),
                    source: SourceRef::Input(input(1)),
                    enabled: true,
                    geometry: LayerGeometry::new(1, 0, 3, 2, Rotation::Deg180),
                    crop: Some(fm_model::CropRect::new(1, 0, 3, 2)),
                    mask,
                    key: None,
                    effects: Vec::new(),
                    opacity: u8::MAX,
                    z_order: 0,
                }],
                animation: fm_model::SceneAnimation::default(),
            });
            project
        };

        let unmasked =
            NativeProjectPlan::compile(&build(None), NativeProjectLimits::default()).unwrap();
        let masked = NativeProjectPlan::compile(
            &build(Some(fm_model::RectMask::new(1, 0, 1, 2))),
            NativeProjectLimits::default(),
        )
        .unwrap();
        assert_eq!(
            (
                masked.active_layer_count(),
                masked.peak_rgba16f_targets(),
                masked.transient_rgba16f_bytes(),
            ),
            (
                unmasked.active_layer_count(),
                unmasked.peak_rgba16f_targets(),
                unmasked.transient_rgba16f_bytes(),
            )
        );

        let source_token = masked.scenes[0].sources[0].0;
        let source = fm_compositor::ImageFrame::new(
            4,
            2,
            16,
            [
                CompositorRgba8::new(255, 0, 0, 255),
                CompositorRgba8::new(255, 255, 0, 255),
                CompositorRgba8::new(0, 0, 255, 255),
                CompositorRgba8::new(255, 0, 255, 255),
                CompositorRgba8::new(0, 255, 255, 255),
                CompositorRgba8::new(255, 255, 255, 255),
                CompositorRgba8::new(0, 255, 0, 255),
                CompositorRgba8::new(128, 128, 128, 255),
            ]
            .into_iter()
            .flat_map(fm_compositor::Rgba8::to_bytes)
            .collect(),
        )
        .unwrap();
        let output = fm_compositor::execute_cpu(
            &masked.scenes[0].composition,
            &[fm_compositor::CpuSourceFrame::new(source_token, &source)],
        )
        .unwrap();
        assert_eq!(
            (0..8)
                .map(|index| output.pixel(index % 4, index / 4).unwrap())
                .collect::<Vec<_>>(),
            vec![
                CompositorRgba8::new(0, 0, 0, 255),
                CompositorRgba8::new(0, 0, 0, 255),
                CompositorRgba8::new(0, 255, 0, 255),
                CompositorRgba8::new(0, 0, 0, 255),
                CompositorRgba8::new(0, 0, 0, 255),
                CompositorRgba8::new(0, 0, 0, 255),
                CompositorRgba8::new(0, 0, 255, 255),
                CompositorRgba8::new(0, 0, 0, 255),
            ]
        );

        for invalid in [
            fm_model::RectMask::new(0, 0, 0, 1),
            fm_model::RectMask::new(3, 0, 1, 1),
            fm_model::RectMask::new(u32::MAX, 0, 2, 1),
        ] {
            assert!(matches!(
                NativeProjectPlan::compile(&build(Some(invalid)), NativeProjectLimits::default()),
                Err(NativeProjectPlanError::Composition {
                    error: PlanError::InvalidMask { layer: 0 },
                    ..
                })
            ));
        }
    }

    #[test]
    fn native_project_plan_rejects_65_total_active_layers() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), Some(input(1)));
        add_scene(
            &mut project,
            scene(10),
            (0_i32..65)
                .map(|z| layer(SourceRef::Input(input(1)), z))
                .collect(),
        );

        assert_eq!(
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()),
            Err(NativeProjectPlanError::TooManyActiveLayers {
                actual: 65,
                maximum: 64,
            })
        );
    }

    #[test]
    fn native_project_plan_routes_recursive_audio_without_collapsing_logical_inputs() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(20), Some(input(1)));
        add_scene_input(&mut project, input(3), scene(30), Some(input(2)));
        add_scene_input(&mut project, input(4), scene(40), None);
        for id in [20, 30, 40] {
            add_scene(&mut project, scene(id), Vec::new());
        }
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();

        assert_eq!(
            plan.audio_route(input(3)),
            Some(NativeAudioRoute::Leaf(input(1)))
        );
        assert_eq!(
            plan.audio_route(input(2)),
            Some(NativeAudioRoute::Leaf(input(1)))
        );
        assert_eq!(plan.audio_route(input(4)), Some(NativeAudioRoute::Silence));
        assert_ne!(input(2), input(3));
    }

    #[test]
    fn native_project_explicit_silence_renders_without_a_physical_source() {
        let mut project = native_plan_project(4, 2);
        add_scene_input(&mut project, input(1), scene(10), None);
        add_scene(&mut project, scene(10), Vec::new());
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = NativeMasterRuntime::preflight_project_local_blocking(
            None,
            &[],
            &plan,
            &mono_audio_format(),
            FrameRate::new(30, 1).unwrap(),
            ClockDomainId::new(NonZeroU128::new(9).unwrap()),
            0,
            NativeAudioLimits::default(),
        )
        .unwrap();
        assert!(master.service_next_frame().unwrap());

        let block = master
            .render_project_frame_audio(&frame_result(0, input(1), None), &plan)
            .unwrap();

        assert_eq!(block.sample_count(), 1_600);
        assert!(block.planes()[0].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn inactive_physical_strip_without_follow_video_remains_audible() {
        let active = input(1);
        let inactive = input(2);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, active);
        add_leaf(&mut project, inactive);
        assert!(project.set_input_audio_strip(
            inactive,
            InputAudioStripState {
                follow_video: false,
                ..InputAudioStripState::default()
            },
        ));
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(active, 0.25), (inactive, 0.5)], 1);
        master.realize_project_audio(&plan).unwrap();

        assert!(master.service_next_frame().unwrap());
        let output = master
            .render_project_frame_audio(&frame_result(0, active, None), &plan)
            .unwrap();

        for sample in output.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.75);
        }
    }

    #[test]
    fn frozen_input_audio_is_silenced_and_resumes() {
        let source = input(1);
        let mut master = audio_test_master(&[(source, 0.5)], 1);
        master.set_frozen_inputs([source]);
        assert!(master.service_next_frame().unwrap());
        let frozen = master
            .render_frame_audio(&frame_result(0, source, None))
            .unwrap();
        for sample in frozen.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.0);
        }

        master.set_frozen_inputs([]);
        assert!(master.service_next_frame().unwrap());
        let resumed = master
            .render_frame_audio(&frame_result(1, source, None))
            .unwrap();
        for sample in resumed.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.5);
        }
    }

    #[test]
    fn inactive_scene_alias_without_follow_video_remains_audible() {
        let physical = input(1);
        let active = input(2);
        let alias = input(3);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, physical);
        add_leaf(&mut project, active);
        add_scene_input(&mut project, alias, scene(10), Some(physical));
        add_scene(&mut project, scene(10), Vec::new());
        assert!(project.set_input_audio_strip(
            alias,
            InputAudioStripState {
                follow_video: false,
                ..InputAudioStripState::default()
            },
        ));
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(physical, 0.5), (active, 0.25)], 1);
        master.realize_project_audio(&plan).unwrap();

        assert!(master.service_next_frame().unwrap());
        let output = master
            .render_project_frame_audio(&frame_result(0, active, None), &plan)
            .unwrap();

        for sample in output.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.75);
        }
    }

    #[test]
    fn project_store_restart_realizes_persisted_strips_in_master_output() {
        let active = input(1);
        let inactive = input(2);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, active);
        add_leaf(&mut project, inactive);
        assert!(project.set_input_audio_strip(
            inactive,
            InputAudioStripState {
                pan: fm_model::InputPanBasisPoints::CENTER,
                gain: InputGainMilliDb::new(-6_021).unwrap(),
                balance: InputBalanceBasisPoints::CENTER,
                delay_samples: InputDelaySamples::default(),
                muted: false,
                soloed: false,
                follow_video: false,
                sends: fm_types::audio_bus::AudioSends::MASTER,
            },
        ));
        let stored = StoredProject::from_project(
            project,
            RuntimeRouting::default(),
            ProjectPosition::default(),
            Vec::new(),
        )
        .unwrap();
        let root = std::env::temp_dir().join(format!(
            "freemixd-native-audio-restart-{}-{}.freemix",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        ProjectStore::new(&root).unwrap().save(&stored).unwrap();
        let restarted = ProjectStore::new(&root).unwrap().load().unwrap();
        let plan = NativeProjectPlan::compile(restarted.project(), NativeProjectLimits::default())
            .unwrap();
        let inactive_gain = native_input_state(&plan, inactive).unwrap().gain.linear();
        let mut master = audio_test_master(&[(active, 0.25), (inactive, 0.5)], 1);
        master.realize_project_audio(&plan).unwrap();

        assert!(master.service_next_frame().unwrap());
        let output = master
            .render_project_frame_audio(&frame_result(0, active, None), &plan)
            .unwrap();
        let expected = 0.25 + 0.5 * inactive_gain;
        for sample in output.plane(0).unwrap() {
            assert!((*sample - expected).abs() < 1.0e-6);
        }

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_leaf_aliases_keep_independent_strip_state_and_transition_gains() {
        let physical = input(1);
        let primary = input(2);
        let secondary = input(3);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, physical);
        add_scene_input(&mut project, primary, scene(10), Some(physical));
        add_scene_input(&mut project, secondary, scene(20), Some(physical));
        add_scene(&mut project, scene(10), Vec::new());
        add_scene(&mut project, scene(20), Vec::new());
        assert!(project.set_input_audio_strip(
            primary,
            InputAudioStripState {
                pan: fm_model::InputPanBasisPoints::CENTER,
                gain: InputGainMilliDb::new(-6_021).unwrap(),
                balance: InputBalanceBasisPoints::CENTER,
                delay_samples: InputDelaySamples::default(),
                muted: false,
                soloed: false,
                follow_video: true,
                sends: fm_types::audio_bus::AudioSends::MASTER,
            },
        ));
        assert!(project.set_input_audio_strip(
            secondary,
            InputAudioStripState {
                pan: fm_model::InputPanBasisPoints::CENTER,
                gain: InputGainMilliDb::UNITY,
                balance: InputBalanceBasisPoints::CENTER,
                delay_samples: InputDelaySamples::default(),
                muted: false,
                soloed: false,
                follow_video: true,
                sends: fm_types::audio_bus::AudioSends::MASTER,
            },
        ));
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let primary_gain = native_input_state(&plan, primary).unwrap().gain.linear();
        let transition =
            frame_result_with_interval(0, primary, Some(secondary), 2_500, 10_000, 2_500, 2_500);
        let mut master = audio_test_master(&[(physical, 1.0)], 1);
        master.realize_project_audio(&plan).unwrap();

        assert!(master.service_next_frame().unwrap());
        let output = master
            .render_project_frame_audio(&transition, &plan)
            .unwrap();
        let expected = primary_gain * 0.75 + 0.25;
        for sample in output.plane(0).unwrap() {
            assert!((*sample - expected).abs() < 1.0e-6);
        }

        assert!(project.set_input_audio_strip(
            secondary,
            InputAudioStripState {
                pan: fm_model::InputPanBasisPoints::CENTER,
                gain: InputGainMilliDb::UNITY,
                balance: InputBalanceBasisPoints::CENTER,
                delay_samples: InputDelaySamples::default(),
                muted: true,
                soloed: false,
                follow_video: true,
                sends: fm_types::audio_bus::AudioSends::MASTER,
            },
        ));
        let muted_plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut muted_master = audio_test_master(&[(physical, 1.0)], 1);
        muted_master.realize_project_audio(&muted_plan).unwrap();
        assert!(muted_master.service_next_frame().unwrap());
        let muted = muted_master
            .render_project_frame_audio(&transition, &muted_plan)
            .unwrap();
        for sample in muted.plane(0).unwrap() {
            assert!((*sample - primary_gain * 0.75).abs() < 1.0e-6);
        }
    }

    #[test]
    fn native_project_applies_persisted_strip_state_immediately_and_transactionally() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        add_scene_input(&mut project, input(2), scene(10), Some(input(1)));
        add_scene(&mut project, scene(10), Vec::new());
        let persisted = InputAudioStripState {
            pan: fm_model::InputPanBasisPoints::CENTER,
            gain: InputGainMilliDb::new(-12_000).unwrap(),
            balance: InputBalanceBasisPoints::new(-2_500).unwrap(),
            delay_samples: InputDelaySamples::new(17).unwrap(),
            muted: true,
            soloed: true,
            follow_video: false,
            sends: fm_types::audio_bus::AudioSends::MASTER,
        };
        assert!(project.set_input_audio_strip(input(1), persisted));
        let alias_persisted = InputAudioStripState {
            pan: fm_model::InputPanBasisPoints::CENTER,
            gain: InputGainMilliDb::new(-6_000).unwrap(),
            balance: InputBalanceBasisPoints::new(2_500).unwrap(),
            delay_samples: InputDelaySamples::new(23).unwrap(),
            muted: false,
            soloed: false,
            follow_video: true,
            sends: fm_types::audio_bus::AudioSends::MASTER,
        };
        assert!(project.set_input_audio_strip(input(2), alias_persisted));
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let source = NativeResolvedSource::RetainedFrame {
            input: input(1),
            frame: retained_frame(ClockDomainId::new(NonZeroU128::new(9).unwrap()), 0, 0),
        };
        let mut master = NativeMasterRuntime::preflight_project_local_blocking(
            None,
            &[source],
            &plan,
            &mono_audio_format(),
            FrameRate::new(30, 1).unwrap(),
            ClockDomainId::new(NonZeroU128::new(9).unwrap()),
            0,
            NativeAudioLimits::default(),
        )
        .unwrap();
        let realized = master.mixer.input_state(input(1)).unwrap();
        assert!(realized.muted);
        assert!(!realized.follow_video);
        assert!((realized.gain.db() + 12.0).abs() < 0.000_1);
        assert_eq!(
            master.mixer.current_linear_gain(input(1)),
            Some(realized.gain.linear())
        );
        assert_eq!(master.mixer.input_delay_samples(input(1)), Some(17));
        let alias = master.mixer.input_state(input(2)).unwrap();
        assert!((alias.gain.db() + 6.0).abs() < 0.000_1);
        assert!(!alias.muted);
        assert!(alias.follow_video);
        assert_eq!(master.mixer.input_delay_samples(input(2)), Some(23));

        let before = master.mixer.input_state(input(1));
        plan.audio_strips_mut().remove(&input(1));
        assert!(matches!(
            master.apply_project_audio_strips(&plan),
            Err(NativeMasterError::MissingAudioRoute { input: missing }) if missing == input(1)
        ));
        assert_eq!(master.mixer.input_state(input(1)), before);
    }

    #[test]
    fn persisted_gain_mute_and_follow_video_control_generated_audio() {
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, input(1));
        assert!(project.set_input_audio_strip(
            input(1),
            InputAudioStripState {
                pan: fm_model::InputPanBasisPoints::CENTER,
                gain: InputGainMilliDb::new(-6_021).unwrap(),
                balance: InputBalanceBasisPoints::CENTER,
                delay_samples: InputDelaySamples::default(),
                muted: false,
                soloed: false,
                follow_video: true,
                sends: fm_types::audio_bus::AudioSends::MASTER,
            },
        ));
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let state = native_input_state(&plan, input(1)).unwrap();
        let format = mono_audio_format();
        let block = fm_audio::AudioBlock::from_planar(format.clone(), vec![vec![1.0; 4]]).unwrap();
        let mut mixer = MasterMixer::new(format.clone()).unwrap();
        mixer
            .add_input(
                input(1),
                format,
                ChannelMapping::identity(mono_audio_format().channels).unwrap(),
                state,
            )
            .unwrap();

        let inactive = mixer.mix(4, &[(input(1), &block)], None).unwrap();
        assert!(
            inactive
                .block
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| *sample == 0.0)
        );
        let selected = mixer.mix(4, &[(input(1), &block)], Some(input(1))).unwrap();
        assert!(
            selected
                .block
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| (*sample - state.gain.linear()).abs() < 0.000_1)
        );

        mixer
            .set_input_state(
                input(1),
                InputState {
                    muted: true,
                    ..state
                },
                0,
            )
            .unwrap();
        let muted = mixer.mix(4, &[(input(1), &block)], Some(input(1))).unwrap();
        assert!(
            muted
                .block
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| *sample == 0.0)
        );
    }

    #[test]
    fn scheduled_input_strip_updates_native_mixers_and_project_plan_transactionally() {
        let source = input(1);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, source);
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(source, 1.0)], 2);
        master.realize_project_audio(&plan).unwrap();
        master.stinger_audio = Some(NativeStingerAudioPlayback {
            masters: BTreeMap::from([(source, Box::new(audio_test_master(&[(source, 1.0)], 2)))]),
            silent_inputs: BTreeSet::new(),
            active_trigger: None,
            ready: None,
        });

        let updated = InputAudioStripState {
            pan: fm_model::InputPanBasisPoints::CENTER,
            gain: InputGainMilliDb::new(-6_000).unwrap(),
            balance: InputBalanceBasisPoints::new(2_500).unwrap(),
            muted: false,
            soloed: true,
            follow_video: false,
            delay_samples: InputDelaySamples::new(2).unwrap(),
            sends: fm_types::audio_bus::AudioSends::MASTER,
        };
        let target = native_audio_input_state(updated).unwrap();
        assert_eq!(master.mixer.current_linear_gain(source), Some(1.0));
        assert_eq!(master.mixer.current_normalized_balance(source), Some(0.0));
        master.set_input_audio_strip(source, updated).unwrap();
        plan.set_input_audio_strip(source, updated).unwrap();
        assert_eq!(master.mixer.input_delay_samples(source), Some(2));
        assert_eq!(master.pending_mixer.input_delay_samples(source), Some(2));
        assert_eq!(master.mixer.input_state(source), Some(target));
        assert_eq!(master.pending_mixer.input_state(source), Some(target));
        assert_eq!(master.mixer.current_linear_gain(source), Some(1.0));
        assert_eq!(master.pending_mixer.current_linear_gain(source), Some(1.0));
        assert_eq!(master.mixer.current_normalized_balance(source), Some(0.0));
        assert_eq!(
            master.pending_mixer.current_normalized_balance(source),
            Some(0.0)
        );
        let stinger = &master.stinger_audio.as_ref().unwrap().masters[&source];
        assert_eq!(stinger.mixer.input_delay_samples(source), Some(2));
        assert_eq!(stinger.pending_mixer.input_delay_samples(source), Some(2));
        assert_eq!(stinger.mixer.input_state(source), Some(target));
        assert_eq!(stinger.pending_mixer.input_state(source), Some(target));
        assert_eq!(stinger.mixer.current_linear_gain(source), Some(1.0));
        assert_eq!(stinger.pending_mixer.current_linear_gain(source), Some(1.0));
        assert_eq!(stinger.mixer.current_normalized_balance(source), Some(0.0));
        assert_eq!(
            stinger.pending_mixer.current_normalized_balance(source),
            Some(0.0)
        );
        assert_eq!(plan.audio_strip(source), Some(updated));

        assert!(master.service_next_frame().unwrap());
        master
            .render_project_frame_audio(&frame_result(0, source, None), &plan)
            .unwrap();
        assert!(
            (master.mixer.current_linear_gain(source).unwrap() - target.gain.linear()).abs()
                < 1.0e-6
        );
        assert_eq!(master.mixer.current_normalized_balance(source), Some(0.25));

        let before = master.mixer.input_delay_samples(source);
        assert!(matches!(
            master.set_input_audio_strip(input(99), updated),
            Err(NativeMasterError::MissingAudioRoute { input: missing }) if missing == input(99)
        ));
        assert_eq!(master.mixer.input_delay_samples(source), before);
    }

    #[test]
    fn persisted_input_delay_is_applied_before_native_master_gain() {
        let source = input(1);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, source);
        assert!(project.set_input_audio_strip(
            source,
            InputAudioStripState {
                delay_samples: InputDelaySamples::new(2).unwrap(),
                ..InputAudioStripState::default()
            },
        ));
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(source, 1.0)], 1);
        master.realize_project_audio(&plan).unwrap();

        assert!(master.service_next_frame().unwrap());
        let output = master
            .render_project_frame_audio(&frame_result(0, source, None), &plan)
            .unwrap();

        assert_eq!(master.mixer.input_delay_samples(source), Some(2));
        assert_eq!(&output.plane(0).unwrap()[..3], &[0.0, 0.0, 1.0]);
    }

    #[test]
    fn native_project_plan_reports_scene_cycles_missing_resources_and_bounds() {
        let mut cyclic = native_plan_project(4, 2);
        add_scene_input(&mut cyclic, input(1), scene(10), None);
        add_scene(
            &mut cyclic,
            scene(10),
            vec![layer(SourceRef::Scene(scene(20)), 0)],
        );
        add_scene(
            &mut cyclic,
            scene(20),
            vec![layer(SourceRef::Scene(scene(10)), 0)],
        );
        assert!(matches!(
            NativeProjectPlan::compile(&cyclic, NativeProjectLimits::default()),
            Err(NativeProjectPlanError::SceneCycle { .. })
        ));

        let mut missing = native_plan_project(4, 2);
        add_scene_input(&mut missing, input(1), scene(10), None);
        add_scene(
            &mut missing,
            scene(10),
            vec![layer(SourceRef::Input(input(99)), 0)],
        );
        assert_eq!(
            NativeProjectPlan::compile(&missing, NativeProjectLimits::default()),
            Err(NativeProjectPlanError::MissingInput(input(99)))
        );

        let mut audio_cycle = native_plan_project(4, 2);
        add_scene_input(&mut audio_cycle, input(1), scene(10), Some(input(2)));
        add_scene_input(&mut audio_cycle, input(2), scene(20), Some(input(1)));
        add_scene(&mut audio_cycle, scene(10), Vec::new());
        add_scene(&mut audio_cycle, scene(20), Vec::new());
        assert!(matches!(
            NativeProjectPlan::compile(&audio_cycle, NativeProjectLimits::default()),
            Err(NativeProjectPlanError::AudioCycle { .. })
        ));

        let mut bounded = native_plan_project(4, 2);
        add_scene_input(&mut bounded, input(1), scene(10), None);
        add_scene(&mut bounded, scene(10), Vec::new());
        assert_eq!(
            NativeProjectPlan::compile(
                &bounded,
                NativeProjectLimits {
                    max_reachable_scenes: 0,
                    ..NativeProjectLimits::default()
                },
            ),
            Err(NativeProjectPlanError::TooManyReachableScenes {
                actual: 1,
                maximum: 0,
            })
        );
        assert_eq!(
            NativeProjectPlan::compile(
                &bounded,
                NativeProjectLimits {
                    max_transient_rgba16f_bytes: 191,
                    ..NativeProjectLimits::default()
                },
            ),
            Err(NativeProjectPlanError::TransientBytesExceeded {
                required: 320,
                maximum: 191,
            })
        );
    }

    #[test]
    fn aggregate_errors_preserve_typed_sources_without_paths() {
        let error = NativeMediaError::from(fm_codec_ffmpeg::Error::InputNotFound);
        assert!(error.source().is_some());
        assert_eq!(
            error.to_string(),
            "local media decode failed: input file was not found"
        );
    }

    #[test]
    fn program_readback_blocking_api_has_owned_private_target_contract() {
        let _: fn(
            &NativeMediaRuntime,
            NonZeroU32,
            NonZeroU32,
        ) -> Result<NativeProgramReadback, NativeMediaError> =
            NativeMediaRuntime::create_program_readback_blocking;
        let _: fn(
            &NativeMediaRuntime,
            &mut NativeProgramReadback,
            &NativeTexture,
        ) -> Result<DiagnosticReadback, NativeMediaError> =
            NativeMediaRuntime::readback_program_blocking;
    }

    #[test]
    fn resolved_source_accessors_preserve_full_width_ids() {
        let local_input = input(1);
        let retained_input = input((1_u128 << 96) + 1);
        let live_input = input((1_u128 << 112) + 1);
        let clock_domain = ClockDomainId::new(NonZeroU128::new(7).unwrap());
        let local = NativeResolvedSource::LocalVideo {
            input: local_input,
            path: PathBuf::from("video.mov"),
        };
        let retained = NativeResolvedSource::RetainedFrame {
            input: retained_input,
            frame: retained_frame(clock_domain, 0, -42),
        };
        let live = NativeResolvedSource::LiveFrame {
            input: live_input,
            frame: retained_frame(clock_domain, 41, -21),
        };

        assert_eq!(local.input(), local_input);
        assert_eq!(retained.input(), retained_input);
        assert_eq!(live.input(), live_input);
        assert!(matches!(local, NativeResolvedSource::LocalVideo { .. }));
        assert!(matches!(
            retained,
            NativeResolvedSource::RetainedFrame { .. }
        ));
        assert!(matches!(live, NativeResolvedSource::LiveFrame { .. }));
    }

    #[test]
    fn mixed_source_validation_precedes_adapter_use() {
        let duplicate = input((1_u128 << 80) + 3);
        let clock_domain = ClockDomainId::new(NonZeroU128::new(7).unwrap());
        let sources = vec![
            NativeResolvedSource::LocalVideo {
                input: duplicate,
                path: PathBuf::from("video.mov"),
            },
            NativeResolvedSource::RetainedFrame {
                input: duplicate,
                frame: retained_frame(clock_domain, 0, 0),
            },
        ];
        assert!(matches!(
            validate_resolved_sources(&sources, None, 2),
            Err(NativeSourcePreflightError::Source(
                NativeSourceError::DuplicateSource(input)
            )) if input == duplicate
        ));

        let local = input(4);
        let sources = [NativeResolvedSource::LocalVideo {
            input: local,
            path: PathBuf::from("video.mov"),
        }];
        assert!(matches!(
            validate_resolved_sources(&sources, None, 1),
            Err(NativeSourcePreflightError::CodecAdapterRequired { input }) if input == local
        ));

        let retained = [NativeResolvedSource::RetainedFrame {
            input: local,
            frame: retained_frame(clock_domain, 0, 0),
        }];
        assert!(validate_resolved_sources(&retained, None, 1).is_ok());
        let live = [NativeResolvedSource::LiveFrame {
            input: local,
            frame: retained_frame(clock_domain, 9, 10),
        }];
        assert!(validate_resolved_sources(&live, None, 1).is_ok());
    }

    #[test]
    fn retained_frame_timing_rebases_pts_and_requires_domain_and_sequence_zero() {
        let source = input(1);
        let clock_domain = ClockDomainId::new(NonZeroU128::new(7).unwrap());
        let other_domain = ClockDomainId::new(NonZeroU128::new(8).unwrap());
        let frame = retained_frame(clock_domain, 0, -42);
        assert_eq!(
            validate_retained_frame_timing(source, &frame, clock_domain),
            Ok((vec![0], -42, 0))
        );
        assert_eq!(
            validate_retained_frame_timing(
                source,
                &retained_frame(clock_domain, 1, 42),
                clock_domain
            ),
            Err(NativeSourceError::InvalidTimeline { input: source })
        );
        assert_eq!(
            validate_retained_frame_timing(
                source,
                &retained_frame(other_domain, 0, 42),
                clock_domain
            ),
            Err(NativeSourceError::InvalidTimeline { input: source })
        );
    }

    #[test]
    fn live_timing_preserves_source_clock_and_accepts_sequence_gaps() {
        let source = input(1);
        let clock_domain = ClockDomainId::new(NonZeroU128::new(7).unwrap());
        let other_domain = ClockDomainId::new(NonZeroU128::new(8).unwrap());
        let seed = retained_frame(clock_domain, 40, -42);
        assert_eq!(
            validate_live_seed_timing(source, &seed),
            Ok((vec![0], -42, 40, clock_domain))
        );
        assert_eq!(
            validate_live_update_timing(
                source,
                &retained_frame(clock_domain, 44, 10),
                -42,
                40,
                clock_domain,
            ),
            Ok(())
        );
        for frame in [
            retained_frame(clock_domain, 40, 10),
            retained_frame(clock_domain, 44, -42),
            retained_frame(other_domain, 44, 10),
        ] {
            assert_eq!(
                validate_live_update_timing(source, &frame, -42, 40, clock_domain),
                Err(NativeSourceError::InvalidTimeline { input: source })
            );
        }
    }

    #[test]
    fn source_validation_preserves_full_width_ids_and_charges_exact_bytes() {
        let low = input(1);
        let high = input((1_u128 << 64) + 1);
        let sources = [(low, 2, 3, 1), (high, 2, 3, 2)];
        let limits = NativeSourceLimits {
            max_media_inputs: 2,
            max_video_frames_per_source: NonZeroU32::new(2).unwrap(),
            max_retained_rgba16f_bytes: 144,
        };

        assert_eq!(
            validate_source_layouts(&sources, limits),
            Ok((Some((2, 3)), 144))
        );
        let ids = sources
            .into_iter()
            .map(|(id, _, _, _)| (id, true))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(ids.len(), 2);
        assert!(registered_source(&ids, low).is_ok());
        assert!(registered_source(&ids, high).is_ok());
    }

    #[test]
    fn source_validation_rejects_count_duplicates_budget_and_dimensions() {
        let first = input(1);
        let second = input(2);
        let limits = NativeSourceLimits {
            max_media_inputs: 2,
            max_video_frames_per_source: NonZeroU32::new(1).unwrap(),
            max_retained_rgba16f_bytes: 64,
        };

        assert_eq!(
            validate_source_layouts(
                &[(first, 2, 2, 1), (second, 2, 2, 1), (input(3), 2, 2, 1)],
                limits
            ),
            Err(NativeSourceError::TooManySources {
                actual: 3,
                maximum: 2
            })
        );
        assert_eq!(
            validate_source_layouts(&[(first, 2, 2, 1), (first, 2, 2, 1)], limits),
            Err(NativeSourceError::DuplicateSource(first))
        );
        assert_eq!(
            validate_source_layouts(&[(first, 2, 2, 0)], limits),
            Err(NativeSourceError::InvalidTimeline { input: first })
        );
        assert_eq!(
            validate_source_layouts(&[(first, 2, 2, 2)], limits),
            Err(NativeSourceError::TooManyFrames {
                input: first,
                actual: 2,
                maximum: 1
            })
        );
        assert_eq!(
            validate_source_layouts(&[(first, 3, 2, 1), (second, 3, 2, 1)], limits),
            Err(NativeSourceError::RetainedBytesExceeded {
                required: 96,
                maximum: 64
            })
        );
        assert_eq!(
            validate_source_layouts(&[(first, 2, 2, 1), (second, 3, 2, 1)], limits),
            Err(NativeSourceError::DimensionMismatch {
                input: second,
                expected_width: 2,
                expected_height: 2,
                actual_width: 3,
                actual_height: 2
            })
        );
    }

    #[test]
    fn source_validation_reports_checked_frame_charge_overflow() {
        let source = input(1);
        assert_eq!(
            validate_source_layouts(
                &[(source, u32::MAX, u32::MAX, 1)],
                NativeSourceLimits {
                    max_media_inputs: 1,
                    max_video_frames_per_source: NonZeroU32::MIN,
                    max_retained_rgba16f_bytes: u64::MAX,
                }
            ),
            Err(NativeSourceError::FrameByteSizeOverflow {
                input: source,
                width: u32::MAX,
                height: u32::MAX
            })
        );
    }

    #[test]
    fn missing_source_lookup_is_typed_and_uses_full_width_id() {
        let missing = input((1_u128 << 64) + 1);
        let sources = BTreeMap::<InputId, bool>::new();
        assert!(matches!(
            registered_source(&sources, missing),
            Err(NativeSourceRenderError::MissingSource { input }) if input == missing
        ));
    }

    #[test]
    fn program_frame_maps_exactly_to_cut_fade_or_wipe() {
        let primary = input(1);
        let secondary = input((1_u128 << 64) + 1);
        let cut = native_mix_plan(ProgramFrame {
            primary,
            secondary: None,
            transition_kind: None,
            mix_numerator: u32::MAX,
            mix_denominator: 0,
            mix_start_numerator: u32::MAX,
            mix_end_numerator: u32::MAX,
        })
        .unwrap();
        assert_eq!(cut.primary, primary);
        assert_eq!(cut.secondary, primary);
        assert_eq!(cut.transition.kind(), TransitionKind::Cut);
        assert_eq!(cut.transition.numerator(), 0);
        assert_eq!(cut.transition.denominator(), 1);

        let identical = native_mix_plan(ProgramFrame {
            primary,
            secondary: Some(primary),
            transition_kind: Some(SwitcherTransitionKind::Fade),
            mix_numerator: u32::MAX,
            mix_denominator: 0,
            mix_start_numerator: u32::MAX,
            mix_end_numerator: u32::MAX,
        })
        .unwrap();
        assert_eq!(identical.primary, primary);
        assert_eq!(identical.secondary, primary);
        assert_eq!(identical.transition.kind(), TransitionKind::Cut);

        let fade = native_mix_plan(ProgramFrame {
            primary,
            secondary: Some(secondary),
            transition_kind: Some(SwitcherTransitionKind::Fade),
            mix_numerator: 7,
            mix_denominator: 11,
            mix_start_numerator: 7,
            mix_end_numerator: 8,
        })
        .unwrap();
        assert_eq!(fade.primary, primary);
        assert_eq!(fade.secondary, secondary);
        assert_eq!(fade.transition.kind(), TransitionKind::Fade);
        assert_eq!(fade.transition.numerator(), 7);
        assert_eq!(fade.transition.denominator(), 11);
        assert!(matches!(
            native_mix_plan(ProgramFrame {
                primary,
                secondary: Some(secondary),
                transition_kind: Some(SwitcherTransitionKind::Fade),
                mix_numerator: 1,
                mix_denominator: 0,
                mix_start_numerator: 1,
                mix_end_numerator: 1,
            }),
            Err(NativeSourceRenderError::InvalidMix(
                TransitionError::ZeroDenominator
            ))
        ));

        let wipe = native_mix_plan(ProgramFrame {
            primary,
            secondary: Some(secondary),
            transition_kind: Some(SwitcherTransitionKind::Wipe),
            mix_numerator: 1,
            mix_denominator: 2,
            mix_start_numerator: 1,
            mix_end_numerator: 2,
        })
        .unwrap();
        assert_eq!(wipe.primary, primary);
        assert_eq!(wipe.secondary, secondary);
        assert_eq!(wipe.transition.kind(), TransitionKind::Wipe);
        assert_eq!(wipe.transition.numerator(), 1);
        assert_eq!(wipe.transition.denominator(), 2);
    }

    #[test]
    fn logical_output_helpers_distinguish_program_settled_and_other_feeds() {
        let primary = input(1);
        let secondary = input(2);
        let program = ProgramFrame {
            primary,
            secondary: Some(secondary),
            transition_kind: Some(SwitcherTransitionKind::Fade),
            mix_numerator: 1,
            mix_denominator: 2,
            mix_start_numerator: 0,
            mix_end_numerator: 1,
        };
        let background = BackgroundPlan {
            primary: FeedLayer::Input(primary),
            secondary: Some(FeedLayer::Input(secondary)),
            transition_kind: Some(SwitcherTransitionKind::Fade),
            mix_numerator: 1,
            mix_denominator: 2,
            fade_to_black: fm_switcher::FadeToBlackPosition::LIVE,
        };
        assert!(is_program_background(&background, program));
        assert_eq!(settled_input(&background), None);

        let settled = BackgroundPlan {
            primary: FeedLayer::Input(primary),
            secondary: None,
            transition_kind: None,
            mix_numerator: 0,
            mix_denominator: 1,
            fade_to_black: fm_switcher::FadeToBlackPosition::LIVE,
        };
        assert!(!is_program_background(&settled, program));
        assert_eq!(settled_input(&settled), Some(primary));

        for black in [
            BackgroundPlan {
                primary: FeedLayer::Black,
                ..settled
            },
            BackgroundPlan {
                primary: FeedLayer::Mix {
                    mix: fm_switcher::MixId::MAIN,
                    frame: 3,
                },
                ..settled
            },
        ] {
            assert_eq!(settled_input(&black), None);
            assert!(!is_program_background(&black, program));
        }
        assert_eq!(
            settled_input(&BackgroundPlan {
                primary: FeedLayer::Input(primary),
                secondary: Some(FeedLayer::Input(secondary)),
                ..settled
            }),
            None
        );
    }

    #[test]
    fn program_frame_preserves_slide_kind_and_progress() {
        let primary = input(1);
        let secondary = input((1_u128 << 64) + 1);
        let slide = native_mix_plan(ProgramFrame {
            primary,
            secondary: Some(secondary),
            transition_kind: Some(SwitcherTransitionKind::Slide),
            mix_numerator: 2,
            mix_denominator: 3,
            mix_start_numerator: 1,
            mix_end_numerator: 2,
        })
        .unwrap();
        assert_eq!(slide.primary, primary);
        assert_eq!(slide.secondary, secondary);
        assert_eq!(slide.transition.kind(), TransitionKind::Slide);
        assert_eq!(slide.transition.numerator(), 2);
        assert_eq!(slide.transition.denominator(), 3);
    }

    #[test]
    fn program_frame_preserves_zoom_and_rejects_stinger() {
        let primary = input(1);
        let secondary = input((1_u128 << 64) + 1);
        let zoom = native_mix_plan(ProgramFrame {
            primary,
            secondary: Some(secondary),
            transition_kind: Some(SwitcherTransitionKind::Zoom),
            mix_numerator: 1,
            mix_denominator: 2,
            mix_start_numerator: 1,
            mix_end_numerator: 2,
        })
        .unwrap();
        assert_eq!(zoom.primary, primary);
        assert_eq!(zoom.secondary, secondary);
        assert_eq!(zoom.transition.kind(), TransitionKind::Zoom);
        assert_eq!(zoom.transition.numerator(), 1);
        assert_eq!(zoom.transition.denominator(), 2);

        let stinger = SwitcherTransitionKind::Stinger(fm_switcher::StingerSlotId::new(1).unwrap());
        assert!(matches!(
            native_mix_plan(ProgramFrame {
                primary,
                secondary: Some(secondary),
                transition_kind: Some(stinger),
                mix_numerator: 1,
                mix_denominator: 2,
                mix_start_numerator: 1,
                mix_end_numerator: 2,
            }),
            Err(NativeSourceRenderError::UnsupportedTransition(actual))
                if actual == stinger
        ));
    }

    #[test]
    fn configured_project_stinger_selects_program_then_preview_at_exact_cut() {
        let program = input(1);
        let preview = input(2);
        let media = input(3);
        let slot = fm_switcher::StingerSlotId::new(1).unwrap();
        let mut project = native_plan_project(4, 2);
        for source in [program, preview, media] {
            add_leaf(&mut project, source);
        }
        project.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(1).unwrap(),
            media,
            true,
            2,
            fm_model::StingerAudioPolicy::Muted,
            fm_model::StingerMissingMediaFallback::Cut,
        ));
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let frame = |frame_index| ProgramFrame {
            primary: program,
            secondary: Some(preview),
            transition_kind: Some(SwitcherTransitionKind::Stinger(slot)),
            mix_numerator: frame_index,
            mix_denominator: 4,
            mix_start_numerator: frame_index,
            mix_end_numerator: frame_index + 1,
        };

        let NativeProjectMixPlan::Stinger(before) =
            native_project_mix_plan(&project, frame(1)).unwrap()
        else {
            panic!("expected a configured Stinger plan");
        };
        assert_eq!(before.program, program);
        assert_eq!(before.preview, preview);
        assert_eq!(before.media, media);
        assert_eq!(before.frame.base(), fm_compositor::StingerBase::Program);

        let NativeProjectMixPlan::Stinger(at_cut) =
            native_project_mix_plan(&project, frame(2)).unwrap()
        else {
            panic!("expected a configured Stinger plan");
        };
        assert_eq!(at_cut.frame.base(), fm_compositor::StingerBase::Preview);
    }

    #[test]
    fn project_stinger_requires_configuration_and_valid_frame_position() {
        let program = input(1);
        let preview = input(2);
        let slot = fm_switcher::StingerSlotId::new(8).unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, program);
        add_leaf(&mut project, preview);
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let frame = ProgramFrame {
            primary: program,
            secondary: Some(preview),
            transition_kind: Some(SwitcherTransitionKind::Stinger(slot)),
            mix_numerator: 0,
            mix_denominator: 4,
            mix_start_numerator: 0,
            mix_end_numerator: 1,
        };

        assert!(matches!(
            native_project_mix_plan(&project, frame),
            Err(NativeSourceRenderError::MissingStingerConfiguration(actual))
                if actual == slot
        ));

        let mut invalid = native_plan_project(4, 2);
        add_leaf(&mut invalid, program);
        add_leaf(&mut invalid, preview);
        invalid.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(8).unwrap(),
            preview,
            true,
            5,
            fm_model::StingerAudioPolicy::Muted,
            fm_model::StingerMissingMediaFallback::Cut,
        ));
        let invalid = NativeProjectPlan::compile(&invalid, NativeProjectLimits::default()).unwrap();
        assert!(matches!(
            native_project_mix_plan(&invalid, frame),
            Err(NativeSourceRenderError::InvalidStinger(
                StingerPlanError::CutPointOutOfRange {
                    cut_point_frame: 5,
                    frame_count: 4,
                }
            ))
        ));
    }

    #[test]
    fn program_frame_preserves_alpha_fade_kind_and_progress() {
        let primary = input(1);
        let secondary = input((1_u128 << 64) + 1);
        let plan = native_mix_plan(ProgramFrame {
            primary,
            secondary: Some(secondary),
            transition_kind: Some(SwitcherTransitionKind::AlphaFade),
            mix_numerator: 3,
            mix_denominator: 5,
            mix_start_numerator: 3,
            mix_end_numerator: 4,
        })
        .unwrap();
        assert_eq!(plan.primary, primary);
        assert_eq!(plan.secondary, secondary);
        assert_eq!(plan.transition.kind(), TransitionKind::AlphaFade);
        assert_eq!(plan.transition.numerator(), 3);
        assert_eq!(plan.transition.denominator(), 5);
    }

    #[test]
    fn prefix_selection_rebases_vfr_pts_and_holds_boundaries_and_end() {
        let source = input(1);
        let offsets = rebased_offsets(source, &[-20_000_000, 20_000_000, 100_000_000]).unwrap();
        assert_eq!(offsets, [0, 40_000_000, 120_000_000]);
        for (deadline, expected) in [
            (0, 0),
            (39_999_999, 0),
            (40_000_000, 1),
            (119_999_999, 1),
            (120_000_000, 2),
            (u64::MAX, 2),
        ] {
            assert_eq!(frame_index_at_deadline(&offsets, deadline), Some(expected));
        }
        assert_eq!(frame_index_at_deadline(&[], 0), None);
        assert_eq!(
            rebased_offsets(source, &[0, 0]),
            Err(NativeSourceError::InvalidTimeline { input: source })
        );
        assert_eq!(
            rebased_offsets(source, &[i64::MIN, i64::MAX]),
            Ok(vec![0, u64::MAX])
        );
    }

    fn source_playback_for_pin_test(
        kind: NativeVideoSourceKind,
        end_of_stream: bool,
    ) -> NativeSourcePlayback {
        let input = input(1);
        NativeSourcePlayback {
            registry: NativeSourceRegistry {
                sources: BTreeMap::from([(
                    input,
                    NativeVideoPrefix {
                        frames: Vec::new(),
                        offsets_ns: Vec::new(),
                        source_pts_origin: 0,
                        last_source_pts: 0,
                        last_sequence: 0,
                        clock_domain: ClockDomainId::new(NonZeroU128::new(1).unwrap()),
                        kind,
                        end_of_stream,
                        in_flight: None,
                        available_for_stinger: false,
                        pinned_for_stinger: false,
                    },
                )]),
                dimensions: None,
                retained_rgba16f_bytes: 0,
                limits: NativeSourceLimits::default(),
                video_delays: BTreeMap::new(),
                frame_rate: None,
                frozen_deadlines: BTreeMap::new(),
            },
            worker: NativeDecodeWorker::spawn(BTreeMap::new()).unwrap(),
            failed: false,
            latest: NativeLatestFrames::default(),
            orphaned: Vec::new(),
        }
    }

    #[test]
    fn video_delays_clamp_to_the_ring_and_shift_presentation_time() {
        let mut playback = source_playback_for_pin_test(NativeVideoSourceKind::Decoded, true);
        let frame_rate = FrameRate::new(30, 1).unwrap();
        playback.set_input_video_delays(frame_rate, [(input(1), 5)]);
        let registry = playback.registry();
        assert_eq!(registry.input_video_delay(input(1)), 5);
        assert_eq!(registry.effective_input_video_delay(input(1)), 5);
        // Five frames at 30 fps are 166_666_666 ns.
        assert_eq!(
            registry
                .presentation_deadline(input(1), ClockTime::from_nanos(1_000_000_000))
                .as_nanos(),
            833_333_334
        );
        // Startup holds black until the delayed instant reaches the source.
        assert!(
            registry
                .frame_at_deadline(input(1), ClockTime::from_nanos(100_000_000))
                .is_none()
        );

        // The source ring keeps at most `max_video_frames_per_source`
        // pictures, so a larger request is clamped to the newest delay it
        // can present.
        let maximum = playback
            .registry()
            .limits()
            .max_video_frames_per_source
            .get();
        playback.set_input_video_delays(frame_rate, [(input(1), 600)]);
        assert_eq!(playback.registry().input_video_delay(input(1)), 600);
        assert_eq!(
            playback.registry().effective_input_video_delay(input(1)),
            maximum - 1
        );
    }

    #[test]
    fn source_playback_relimit_is_transactional_and_bounds_future_refills() {
        let mut playback = source_playback_for_pin_test(NativeVideoSourceKind::Retained, true);
        playback.registry.retained_rgba16f_bytes = 64;
        assert!(matches!(
            playback.validate_retained_byte_limit(63),
            Err(NativeSourcePlaybackError::Source(
                NativeSourceError::RetainedBytesExceeded {
                    required: 64,
                    maximum: 63,
                }
            ))
        ));
        assert_eq!(
            playback.registry.limits.max_retained_rgba16f_bytes,
            NativeSourceLimits::DEFAULT_MAX_RETAINED_RGBA16F_BYTES
        );

        playback.validate_retained_byte_limit(64).unwrap();
        playback.set_retained_byte_limit(64);
        assert_eq!(playback.registry.limits.max_retained_rgba16f_bytes, 64);
        assert_eq!(playback.registry.retained_rgba16f_bytes, 64);
    }

    #[test]
    fn stinger_pin_requires_bounded_eos_and_rejects_live_sources() {
        let source = input(1);
        let mut complete = source_playback_for_pin_test(NativeVideoSourceKind::Decoded, true);
        complete.pin_stinger_source(source).unwrap();
        assert!(complete.registry.sources[&source].pinned_for_stinger);

        let mut incomplete = source_playback_for_pin_test(NativeVideoSourceKind::Decoded, false);
        assert!(matches!(
            incomplete.pin_stinger_source(source),
            Err(NativeSourcePlaybackError::StingerSourceNotFullyPreloaded {
                input,
                retained_frames: 0,
                maximum_frames: 8,
            }) if input == source
        ));
        assert!(!incomplete.registry.sources[&source].pinned_for_stinger);

        let mut live = source_playback_for_pin_test(NativeVideoSourceKind::Live, false);
        assert!(matches!(
            live.pin_stinger_source(source),
            Err(NativeSourcePlaybackError::StingerSourceIsLive { input }) if input == source
        ));
    }

    #[test]
    fn clip_local_stinger_cadence_restarts_and_pinned_frames_never_evict() {
        let rate = FrameRate::new(25, 1).unwrap();
        let offsets = [0, 40_000_000, 80_000_000];
        for (frame, expected_deadline, expected_source_frame) in [
            (0, 39_999_999, 0),
            (1, 79_999_999, 1),
            (2, 119_999_999, 2),
            (3, 159_999_999, 2),
        ] {
            let deadline = stinger_frame_deadline(rate, frame).unwrap();
            assert_eq!(deadline.as_nanos(), expected_deadline);
            assert_eq!(
                frame_index_at_deadline(&offsets, deadline.as_nanos()),
                Some(expected_source_frame)
            );
        }
        assert_eq!(
            source_eviction_count(&offsets, true, ClockTime::from_nanos(u64::MAX)),
            0
        );
        assert_eq!(
            source_eviction_count(&offsets, false, ClockTime::from_nanos(u64::MAX)),
            2
        );
    }

    #[test]
    fn bounded_preflight_request_is_video_only() {
        let request = prefix_decode_request(
            ClockDomainId::new(NonZeroU128::new(1).unwrap()),
            StreamSelector::Best,
            NonZeroU32::new(8).unwrap(),
        );
        assert_eq!(request.video.unwrap().count.get(), 8);
        assert!(request.audio.is_none());
    }

    #[test]
    fn eviction_retains_floor_anchor_and_every_future_frame() {
        let offsets = [0, 40, 125, 210];
        assert_eq!(floor_anchor_eviction_count(&offsets, ClockTime::ZERO), 0);
        assert_eq!(
            floor_anchor_eviction_count(&offsets, ClockTime::from_nanos(124)),
            1
        );
        assert_eq!(
            floor_anchor_eviction_count(&offsets, ClockTime::from_nanos(125)),
            2
        );
        assert_eq!(
            floor_anchor_eviction_count(&offsets, ClockTime::from_nanos(u64::MAX)),
            3
        );
    }

    #[test]
    fn coverage_requires_latest_pts_until_eos() {
        assert!(!source_covers_deadline(None, false, ClockTime::ZERO));
        assert!(source_covers_deadline(
            Some(100),
            false,
            ClockTime::from_nanos(100)
        ));
        assert!(!source_covers_deadline(
            Some(100),
            false,
            ClockTime::from_nanos(101)
        ));
        assert!(source_covers_deadline(
            Some(100),
            true,
            ClockTime::from_nanos(u64::MAX)
        ));
    }

    #[test]
    fn refill_state_obeys_watermark_ring_budget_and_single_flight() {
        assert_eq!(
            refill_page_size(4, false, false, 8, u64::MAX),
            NonZeroU32::new(4)
        );
        assert_eq!(
            refill_page_size(3, false, false, 5, u64::MAX),
            NonZeroU32::new(2)
        );
        assert_eq!(refill_page_size(1, false, false, 8, 1), NonZeroU32::new(1));
        assert_eq!(refill_page_size(5, false, false, 8, 8), None);
        assert_eq!(refill_page_size(1, true, false, 8, 8), None);
        assert_eq!(refill_page_size(1, false, true, 8, 8), None);
        assert_eq!(refill_page_size(1, false, false, 8, 0), None);
    }

    #[test]
    fn retained_eos_uses_an_idle_worker_and_never_schedules_refill() {
        assert_eq!(refill_page_size(1, false, true, 8, u64::MAX), None);
        drop(NativeDecodeWorker::spawn(BTreeMap::new()).unwrap());
    }

    #[test]
    fn vfr_page_seams_preserve_origin_pts_and_global_sequence() {
        let source = input(1);
        let first =
            validate_timing_values(source, &[-20, 20, 100], &[0, 1, 2], -20, None, 0).unwrap();
        assert_eq!(first, (vec![0, 40, 120], 100, 2));
        let second =
            validate_timing_values(source, &[175, 260], &[3, 4], -20, Some(100), 3).unwrap();
        assert_eq!(second, (vec![195, 280], 260, 4));

        assert_eq!(
            validate_timing_values(source, &[100], &[3], -20, Some(100), 3),
            Err(NativeSourceError::InvalidTimeline { input: source })
        );
        assert_eq!(
            validate_timing_values(source, &[175], &[4], -20, Some(100), 3),
            Err(NativeSourceError::InvalidTimeline { input: source })
        );
    }

    #[test]
    fn absolute_audio_spans_are_exact_at_integer_and_fractional_rates() {
        let rate = FrameRate::new(25, 1).unwrap();
        assert_eq!(
            absolute_frame_sample_span(0, 48_000, rate).unwrap(),
            (0, 1_920)
        );
        assert_eq!(
            absolute_frame_sample_span(123, 48_000, rate).unwrap(),
            (236_160, 238_080)
        );

        let ntsc = FrameRate::new(60_000, 1_001).unwrap();
        assert_eq!(
            absolute_frame_sample_span(0, 48_000, ntsc).unwrap(),
            (0, 800)
        );
        assert_eq!(
            absolute_frame_sample_span(1, 48_000, ntsc).unwrap(),
            (800, 1_601)
        );
        assert_eq!(
            absolute_frame_sample_span(59_999, 48_000, ntsc).unwrap(),
            (48_047_199, 48_048_000)
        );
    }

    #[test]
    fn output_audio_timing_uses_absolute_samples_and_contiguous_normalized_endpoints() {
        let clock_domain = ClockDomainId::new(NonZeroU128::new(3).unwrap());
        let rate = FrameRate::new(60_000, 1_001).unwrap();
        let first_span = absolute_frame_sample_span(41, 48_000, rate).unwrap();
        let second_span = absolute_frame_sample_span(42, 48_000, rate).unwrap();
        let first =
            output_audio_timing(41, first_span.0, first_span.1, 48_000, clock_domain).unwrap();
        let second =
            output_audio_timing(42, second_span.0, second_span.1, 48_000, clock_domain).unwrap();

        assert_eq!(first.original_timestamp().timestamp().ticks(), 32_832);
        assert_eq!(
            first.original_timestamp().time_base(),
            TimeBase::new(1, 48_000).unwrap()
        );
        assert_eq!(first.sequence().get(), 41);
        assert_eq!(second.sequence().get(), 42);
        assert_eq!(
            first.presentation_timestamp().as_nanos()
                + i64::try_from(first.duration().as_nanos()).unwrap(),
            second.presentation_timestamp().as_nanos()
        );
    }

    #[test]
    fn audio_pages_validate_global_sequence_and_sample_continuity_transactionally() {
        let source_id = input(1);
        let format = mono_audio_format();
        let clock_domain = ClockDomainId::new(NonZeroU128::new(9).unwrap());
        let mut source = audio_source(
            vec![audio_chunk(100, &[1.0, 2.0]), audio_chunk(102, &[3.0])],
            false,
        );
        assert_eq!(source.next_sample, 103);
        assert_eq!(source.next_sequence, 2);

        let invalid = [audio_block(3, 103, &[4.0], &format, clock_domain)];
        assert!(matches!(
            validate_audio_page(source_id, &source, &invalid, clock_domain),
            Err(NativeMasterError::InvalidTimeline { input }) if input == source_id
        ));
        assert_eq!(source.next_sample, 103);
        assert_eq!(source.next_sequence, 2);
        let valid = [audio_block(2, 103, &[4.0], &format, clock_domain)];
        let page = validate_audio_page(source_id, &source, &valid, clock_domain).unwrap();
        commit_audio_page(&mut source, &valid, page).unwrap();
        assert_eq!(source.next_sample, 104);
        assert_eq!(
            source.synchronizer.unwrap().telemetry().accepted_blocks(),
            3
        );
    }

    #[test]
    fn synchronizer_render_crosses_audio_page_seams() {
        let mut source = audio_source(
            vec![
                audio_chunk(0, &[1.0, 2.0, 3.0]),
                audio_chunk(3, &[4.0, 5.0, 6.0, 7.0]),
            ],
            false,
        );
        let timing = output_audio_timing(
            0,
            0,
            6,
            48_000,
            ClockDomainId::new(NonZeroU128::new(9).unwrap()),
        )
        .unwrap();
        let synchronizer = source.synchronizer.as_mut().unwrap();
        let plan = synchronizer
            .plan_render(master_audio_interval(timing), 6)
            .unwrap();
        let mut output = [-1.0; 6];
        synchronizer
            .render_planned_into(plan, &mut [&mut output])
            .unwrap();
        for (actual, expected) in output.into_iter().zip([1.0, 2.0, 3.0, 4.0, 5.0, 6.0]) {
            assert_sample_exact(actual, expected);
        }
    }

    #[test]
    fn arbitrary_source_coordinate_maps_file_first_pts_to_master_zero() {
        let source_rate = fm_types::SampleRate::new(44_100).unwrap();
        let output_rate = fm_types::SampleRate::new(48_000).unwrap();
        let layout = fm_types::ChannelLayout::new(vec![fm_types::Channel::Mono]).unwrap();
        let source_format = AudioFormat {
            sample_rate: source_rate,
            sample_format: SampleFormat::F32,
            channels: layout.clone(),
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(9).unwrap());
        let mapping_domain = MappingClockDomainId::new(clock_domain.get());
        let source_sample = 44_101;
        let source_timestamp =
            normalized_sample_endpoint(i128::from(source_sample), 44_100).unwrap();
        let mapping = ClockMapping::new(
            ClockSnapshot::new(
                mapping_domain,
                ClockTime::from_nanos(u64::try_from(source_timestamp).unwrap()),
            ),
            ClockSnapshot::new(mapping_domain, ClockTime::ZERO),
            0,
        )
        .unwrap();
        let mut synchronizer = ClockMappedAudioSynchronizer::new(
            source_rate,
            output_rate,
            layout,
            mapping,
            AudioCadenceOrigin::new(
                NormalizedTimestamp::from_nanos(source_timestamp),
                source_sample,
            ),
            AudioCadenceOrigin::new(NormalizedTimestamp::from_nanos(0), 0),
            AudioSynchronizerLimits::default(),
        )
        .unwrap();
        synchronizer
            .push(&audio_block(
                0,
                source_sample,
                &[0.25, 0.5, 0.75],
                &source_format,
                clock_domain,
            ))
            .unwrap();
        let timing = output_audio_timing(0, 0, 2, 48_000, clock_domain).unwrap();
        let plan = synchronizer
            .plan_render(master_audio_interval(timing), 2)
            .unwrap();
        let mut output = [0.0; 2];
        synchronizer
            .render_planned_into(plan, &mut [&mut output])
            .unwrap();
        assert_sample_exact(output[0], 0.25);
    }

    #[test]
    fn eos_straddle_synthesizes_contiguous_cadence_silence() {
        let source_id = input(1);
        let mut master = silent_test_master(source_id, 1);
        master.frame_rate = FrameRate::new(12_000, 1).unwrap();
        master
            .scratch
            .rendered
            .insert(source_id, vec![vec![0.0; fm_audio::MAX_SAMPLES_PER_BLOCK]]);
        master.sources.insert(
            source_id,
            audio_source(vec![audio_chunk(0, &[0.1, 0.2, 0.3])], true),
        );
        assert!(master.service_next_frame().unwrap());
        let block = master
            .render_frame_audio(&frame_result(0, source_id, None))
            .unwrap();
        assert_eq!(block.plane(0).unwrap(), &[0.1, 0.2, 0.3, 0.0]);
    }

    /// IN-003: a pushed source mixes exactly the audio handed it for each
    /// realized frame, resampled to the frame's Master sample count, and
    /// silence for a frame nothing was pushed for; it never decodes.
    #[test]
    fn pushed_sources_mix_each_frames_audio_and_silence_when_absent() {
        let source_id = input(1);
        let mut master = silent_test_master(source_id, 4);
        master.frame_rate = FrameRate::new(12_000, 1).unwrap();
        master.attach_pushed_audio(source_id).unwrap();
        assert!(matches!(
            master.attach_pushed_audio(source_id),
            Err(NativeMasterError::DecodeContract { .. })
        ));
        let format = master.format.clone();
        let domain = master.clock_domain;
        master
            .push_frame_audio(
                source_id,
                0,
                &audio_block(0, 0, &[0.0, 1.0], &format, domain),
            )
            .unwrap();
        master
            .push_frame_audio(
                source_id,
                2,
                &audio_block(1, 8, &[0.5, 0.25, -0.25, -0.5], &format, domain),
            )
            .unwrap();
        let mut rendered = Vec::new();
        for frame in 0..3 {
            assert!(master.service_next_frame().unwrap());
            let block = master
                .render_frame_audio(&frame_result(frame, source_id, None))
                .unwrap();
            rendered.push(block.plane(0).unwrap().to_vec());
        }
        assert_eq!(
            rendered[0],
            fm_engine::fm_playback::resample_linear(&[0.0, 1.0], 4)
        );
        assert_eq!(rendered[1], [0.0; 4]);
        assert_eq!(rendered[2], [0.5, 0.25, -0.25, -0.5]);
        assert!(
            master.sources[&source_id]
                .pushed
                .as_ref()
                .unwrap()
                .frames
                .is_empty()
        );
    }

    #[test]
    fn synchronizer_occupancy_aggregates_into_native_telemetry() {
        let source_id = input(1);
        let mut master = silent_test_master(source_id, 1);
        master.frame_rate = FrameRate::new(24_000, 1).unwrap();
        master
            .scratch
            .rendered
            .insert(source_id, vec![vec![0.0; fm_audio::MAX_SAMPLES_PER_BLOCK]]);
        master.sources.insert(
            source_id,
            audio_source(vec![audio_chunk(0, &[1.0, 2.0, 3.0, 4.0])], true),
        );
        assert_eq!(
            (
                master.retained_blocks(),
                master.retained_samples(),
                master.retained_bytes()
            ),
            (1, 4, 16)
        );
        assert!(master.service_next_frame().unwrap());
        master
            .render_frame(&frame_result(0, source_id, None))
            .unwrap();
        assert_eq!(master.retained_samples(), 2);
        assert_eq!(master.retained_bytes(), 8);
    }

    #[test]
    fn inactive_decoded_sources_advance_on_every_master_interval() {
        let active = input(1);
        let inactive = input(2);
        let mut master = audio_test_master(&[(active, 0.25), (inactive, -0.25)], 1);

        assert!(master.service_next_frame().unwrap());
        master
            .render_frame_audio(&frame_result(0, active, None))
            .unwrap();

        for source in [active, inactive] {
            let telemetry = master.sources[&source]
                .synchronizer
                .as_ref()
                .unwrap()
                .telemetry();
            assert_eq!(telemetry.rendered_intervals(), 1);
            assert_eq!(telemetry.rendered_samples(), 1_920);
            assert_eq!(telemetry.buffered_samples(), 3_840);
        }
    }

    #[test]
    fn multi_source_render_preflight_rolls_back_every_cursor() {
        let first = input(1);
        let second = input(2);
        let mut master = audio_test_master(&[(first, 0.25), (second, -0.25)], 1);
        master.sources.insert(
            second,
            audio_source(vec![audio_chunk(0, &[0.5; 32])], false),
        );
        master.ready_frame = Some((0, 0, 1_920));
        let retained = master.retained_samples();

        assert!(matches!(
            master.render_frame_audio(&frame_result(0, first, Some(second))),
            Err(NativeMasterError::Synchronizer(
                fm_audio::AudioSynchronizerError::NeedMoreInput { .. }
            ))
        ));
        assert_eq!(master.expected_next_frame(), 0);
        assert_eq!(master.retained_samples(), retained);
        for source in [first, second] {
            assert_eq!(
                master.sources[&source]
                    .synchronizer
                    .as_ref()
                    .unwrap()
                    .telemetry()
                    .rendered_intervals(),
                0
            );
        }
    }

    #[test]
    fn restored_decoded_master_starts_at_absolute_frame_cadence() {
        let source_id = input(1);
        let mut master = audio_test_master(&[(source_id, 0.25)], 1);
        let restored_frame = 2;
        let start_sample = absolute_frame_sample_span(restored_frame, 48_000, master.frame_rate)
            .unwrap()
            .0;
        master.expected_next_frame = restored_frame;
        master.sources.insert(
            source_id,
            audio_source_at_master(
                &[audio_chunk(0, &vec![0.25; 3 * 1_920])],
                true,
                start_sample,
            ),
        );

        assert!(master.service_next_frame().unwrap());
        let block = master
            .render_frame_audio(&frame_result(restored_frame, source_id, None))
            .unwrap();
        assert_eq!(
            block.timing().original_timestamp().timestamp().ticks(),
            3_840
        );
        assert_eq!(block.sample_count(), 1_920);
        for sample in block.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.25);
        }
    }

    #[test]
    #[ignore = "requires FFmpeg and ffprobe"]
    fn deep_restored_44_1k_nonzero_pts_positions_without_pcm_prefix_and_preserves_phase() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("deep-restored.nut");
        let status = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:size=64x48:rate=25:d=15",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=44100:duration=15",
                "-filter_complex",
                "[0:v]setpts=PTS+2/TB[v];[1:a]asetpts=PTS+2/TB[a]",
                "-map",
                "[v]",
                "-map",
                "[a]",
                "-c:v",
                "ffv1",
                "-c:a",
                "pcm_s16le",
                "-f",
                "nut",
            ])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let adapter = Adapter::new(fm_codec_ffmpeg::Config {
            allowed_root: Some(directory.path().to_owned()),
            ..fm_codec_ffmpeg::Config::default()
        })
        .unwrap();
        let source_id = input(1);
        let restored_frame = 251;
        let clock_domain = ClockDomainId::new(NonZeroU128::new(9).unwrap());
        let mut master = NativeMasterRuntime::preflight_local_blocking(
            Some(&adapter),
            &[NativeResolvedSource::LocalVideo {
                input: source_id,
                path,
            }],
            mono_audio_format(),
            FrameRate::new(25, 1).unwrap(),
            clock_domain,
            restored_frame,
            NativeAudioLimits::default(),
        )
        .unwrap();
        let telemetry = master.audio_telemetry();
        assert!(telemetry.positioned_samples > 400_000);
        assert!(master.retained_samples() <= NativeAudioLimits::default().max_samples_per_page);
        let synchronizer = master.sources[&source_id].synchronizer.as_ref().unwrap();
        assert!(synchronizer.source_origin().timestamp().as_nanos() > 10_000_000_000);

        assert!(master.service_next_frame().unwrap());
        let block = master
            .render_frame_audio(&frame_result(restored_frame, source_id, None))
            .unwrap();
        let first = block.plane(0).unwrap()[0];
        let second = block.plane(0).unwrap()[1];
        let expected_first = 0.125 * (std::f64::consts::TAU * 440.0 * 10.04).sin();
        let expected_second =
            0.125 * (std::f64::consts::TAU * 440.0 * (10.04 + 1.0 / 48_000.0)).sin();
        assert!((f64::from(first) - expected_first).abs() < 0.003);
        assert!((f64::from(second) - expected_second).abs() < 0.003);
    }

    #[test]
    #[ignore = "requires FFmpeg and ffprobe"]
    #[allow(clippy::too_many_lines)]
    fn media_timeline_offsets_trim_early_audio_and_pad_delayed_audio() {
        let directory = tempfile::tempdir().unwrap();
        for (name, video_pts, audio_pts, delayed, negative_origin) in [
            ("early.mov", "PTS+2/TB", "PTS+1.95/TB", false, false),
            ("delayed.mov", "PTS+2/TB", "PTS+2.05/TB", true, false),
            ("negative.mkv", "PTS", "PTS-0.05/TB", false, true),
        ] {
            let path = directory.path().join(name);
            let filter = format!(
                "[0:v]setpts={video_pts}[v];[1:a]asetpts={audio_pts},asetnsamples=n=441:p=1[a]"
            );
            let status = Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-copyts",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=black:size=64x48:rate=25:d=3",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=44100:duration=3",
                    "-filter_complex",
                    &filter,
                    "-map",
                    "[v]",
                    "-map",
                    "[a]",
                    "-c:v",
                    "mpeg4",
                    "-c:a",
                    "pcm_s16le",
                    "-avoid_negative_ts",
                    "disabled",
                ])
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success());
            let adapter = Adapter::new(fm_codec_ffmpeg::Config {
                allowed_root: Some(directory.path().to_owned()),
                ..fm_codec_ffmpeg::Config::default()
            })
            .unwrap();
            let source_id = input(1);
            let clock_domain = ClockDomainId::new(NonZeroU128::new(9).unwrap());
            let mut master = NativeMasterRuntime::preflight_local_blocking(
                Some(&adapter),
                &[NativeResolvedSource::LocalVideo {
                    input: source_id,
                    path,
                }],
                mono_audio_format(),
                FrameRate::new(25, 1).unwrap(),
                clock_domain,
                0,
                NativeAudioLimits::default(),
            )
            .unwrap();
            if negative_origin {
                assert!(
                    master.sources[&source_id]
                        .timeline_origin
                        .timestamp()
                        .as_nanos()
                        < 0
                );
            }
            assert!(master.service_next_frame().unwrap());
            let first = master
                .render_frame_audio(&frame_result(0, source_id, None))
                .unwrap();
            if delayed {
                let onset = master.sources[&source_id].audio_start_master_sample;
                let first_silence = usize::try_from(onset.min(1_920)).unwrap();
                assert!(
                    first.plane(0).unwrap()[..first_silence]
                        .iter()
                        .all(|sample| sample.abs() < 1.0e-7)
                );
                let mut ready = false;
                for _ in 0..1_000 {
                    if master.service_next_frame().unwrap() {
                        ready = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                assert!(ready);
                let second = master
                    .render_frame_audio(&frame_result(1, source_id, None))
                    .unwrap();
                if onset > 1_920 {
                    let second_silence = usize::try_from(onset - 1_920).unwrap();
                    assert!(
                        second.plane(0).unwrap()[..second_silence]
                            .iter()
                            .all(|sample| sample.abs() < 1.0e-7)
                    );
                }
                assert!(
                    second
                        .plane(0)
                        .unwrap()
                        .iter()
                        .any(|sample| sample.abs() > 0.01)
                );
                assert!(master.audio_telemetry().leading_silence_samples >= onset);
            } else {
                assert!(
                    first.plane(0).unwrap()[32..]
                        .iter()
                        .any(|sample| sample.abs() > 0.01)
                );
                assert_eq!(master.audio_telemetry().leading_silence_samples, 0);
            }

            let positioned_before_restart = master.audio_telemetry().positioned_samples;
            master.restart_clip_at(0).unwrap();
            let mut replay_ready = false;
            for _ in 0..1_000 {
                if master.service_next_frame().unwrap() {
                    replay_ready = true;
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
            assert!(replay_ready);
            let replay = master
                .render_frame_audio(&frame_result(0, source_id, None))
                .unwrap();
            assert_eq!(replay.plane(0), first.plane(0));
            if !delayed {
                assert!(master.audio_telemetry().positioned_samples > positioned_before_restart);
            }
        }
    }

    #[test]
    fn uncovered_tiny_blocks_fail_at_the_per_source_ring_bound() {
        let source_id = input(1);
        let mut master = silent_test_master(source_id, 1);
        let chunks = (0..8)
            .map(|sample| audio_chunk(sample, &[1.0]))
            .collect::<Vec<_>>();
        master
            .sources
            .insert(source_id, audio_source(chunks, false));
        master.limits.max_blocks_per_source = NonZeroU32::new(8).unwrap();
        master.limits.max_blocks_per_page = NonZeroU32::new(4).unwrap();

        assert!(matches!(
            master.service_next_frame(),
            Err(NativeMasterError::BoundsExceeded)
        ));
    }

    #[test]
    fn only_uncovered_source_bypasses_watermark_and_reserves_actual_count() {
        let starved = input(1);
        let covered = input(2);
        let mut master = audio_test_master(&[(starved, 0.1), (covered, 0.2)], 1);
        master.sources.insert(
            starved,
            audio_source(
                (0..30).map(|sample| audio_chunk(sample, &[0.1])).collect(),
                false,
            ),
        );
        master.sources.insert(
            covered,
            audio_source(
                (0..9)
                    .map(|block| audio_chunk(block * 300, &[0.2; 300]))
                    .collect(),
                false,
            ),
        );

        assert!(!master.service_next_frame().unwrap());
        assert_eq!(
            master.sources[&starved]
                .in_flight
                .map(|reservation| reservation.count.get()),
            Some(2)
        );
        assert!(master.sources[&covered].in_flight.is_none());
        let telemetry = master.audio_telemetry();
        assert_eq!(telemetry.reservation_requests, 1);
        assert_eq!(telemetry.reserved_blocks, 2);
        assert_eq!(telemetry.peak_reserved_blocks, 2);
        assert_eq!(telemetry.source_stalls, 1);
    }

    #[test]
    fn urgent_high_id_reserves_before_low_id_speculation_at_exact_global_budget() {
        let speculative = input(1);
        let urgent = input(2);
        let mut master = audio_test_master(&[(speculative, 0.1), (urgent, 0.2)], 1);
        master.sources.insert(
            speculative,
            audio_source(vec![audio_chunk(0, &[0.1; 2_400])], false),
        );
        master.sources.insert(
            urgent,
            audio_source(
                (0..30).map(|sample| audio_chunk(sample, &[0.2])).collect(),
                false,
            ),
        );
        let retained_samples = 2_430;
        let speculative_reservation = NativeAudioLimits::default().max_samples_per_page;
        master.limits.max_retained_blocks = 47;
        master.limits.max_retained_samples = retained_samples + speculative_reservation;
        master.limits.max_retained_bytes =
            (retained_samples + speculative_reservation) * size_of::<f32>();

        assert!(!master.service_next_frame().unwrap());
        assert!(master.sources[&speculative].in_flight.is_none());
        assert_eq!(
            master.sources[&urgent]
                .in_flight
                .map(|reservation| reservation.charge),
            Some(NativeAudioCharge {
                blocks: 2,
                samples: 8_192,
                bytes: 8_192 * size_of::<f32>(),
            })
        );
        assert_eq!(
            master.limits.max_retained_blocks,
            master.retained_blocks() + 16
        );
        assert_eq!(
            master.limits.max_retained_samples,
            master.retained_samples() + speculative_reservation
        );
        assert_eq!(
            master.limits.max_retained_bytes,
            master.retained_bytes() + speculative_reservation * size_of::<f32>()
        );
        assert_eq!(master.audio_telemetry().reservation_requests, 1);
    }

    #[test]
    fn eos_padding_preflights_all_sources_before_any_commit() {
        let first = input(1);
        let second = input(2);
        let mut master = audio_test_master(&[(first, 0.1), (second, 0.2)], 1);
        master.frame_rate = FrameRate::new(12_000, 1).unwrap();
        master
            .sources
            .insert(first, audio_source(vec![audio_chunk(0, &[0.1; 3])], true));
        master
            .sources
            .insert(second, audio_source(vec![audio_chunk(0, &[0.2; 3])], true));
        master.limits.max_retained_samples = 7;
        master.limits.max_retained_bytes = 7 * size_of::<f32>();
        let before = [first, second].map(|input| {
            master.sources[&input]
                .synchronizer
                .as_ref()
                .unwrap()
                .telemetry()
        });

        assert!(matches!(
            master.service_next_frame(),
            Err(NativeMasterError::BoundsExceeded)
        ));
        for (input, expected) in [first, second].into_iter().zip(before) {
            assert_eq!(
                master.sources[&input]
                    .synchronizer
                    .as_ref()
                    .unwrap()
                    .telemetry(),
                expected
            );
        }
        assert_eq!(master.audio_telemetry().eos_padding_blocks, 0);
    }

    #[test]
    fn multi_block_eos_late_bound_failure_rolls_back_every_source() {
        let first = input(1);
        let second = input(2);
        let mut master = audio_test_master(&[(first, 0.1), (second, 0.2)], 1);
        master.frame_rate = FrameRate::new(8_000, 1).unwrap();
        master
            .sources
            .insert(first, audio_source(vec![audio_chunk(0, &[0.1])], true));
        master
            .sources
            .insert(second, audio_source(vec![audio_chunk(0, &[0.2])], true));
        master.limits.max_samples_per_page = 2;
        master.limits.max_retained_blocks = 8;
        master.limits.max_retained_samples = 11;
        master.limits.max_retained_bytes = 11 * size_of::<f32>();
        let before = [first, second].map(|input| {
            let source = &master.sources[&input];
            (
                source.next_sample,
                source.next_sequence,
                source.synchronizer.as_ref().unwrap().telemetry(),
            )
        });

        assert!(matches!(
            master.service_next_frame(),
            Err(NativeMasterError::BoundsExceeded)
        ));
        assert_eq!(master.scratch.padding_spans.len(), 6);
        for (input, expected) in [first, second].into_iter().zip(before) {
            let source = &master.sources[&input];
            assert_eq!(
                (
                    source.next_sample,
                    source.next_sequence,
                    source.synchronizer.as_ref().unwrap().telemetry(),
                ),
                expected
            );
        }
        assert_eq!(master.audio_telemetry().eos_padding_blocks, 0);
        assert_eq!(master.audio_telemetry().eos_padding_samples, 0);
    }

    #[test]
    fn eos_padding_reuses_preallocated_staging_for_multiple_blocks() {
        let source_id = input(1);
        let mut master = audio_test_master(&[(source_id, 0.1)], 1);
        master.frame_rate = FrameRate::new(8_000, 1).unwrap();
        master
            .sources
            .insert(source_id, audio_source(vec![audio_chunk(0, &[0.1])], true));
        master.limits.max_samples_per_page = 2;
        let spans_pointer = master.scratch.padding_spans.as_ptr();
        let spans_capacity = master.scratch.padding_spans.capacity();
        let sources_pointer = master.scratch.padding_sources.as_ptr();
        let sources_capacity = master.scratch.padding_sources.capacity();

        assert!(master.service_next_frame().unwrap());
        assert_eq!(master.scratch.padding_spans.len(), 3);
        assert_eq!(master.scratch.padding_spans.as_ptr(), spans_pointer);
        assert_eq!(master.scratch.padding_spans.capacity(), spans_capacity);
        assert_eq!(master.scratch.padding_sources.as_ptr(), sources_pointer);
        assert_eq!(master.scratch.padding_sources.capacity(), sources_capacity);
        assert_eq!(master.audio_telemetry().eos_padding_blocks, 3);
        assert_eq!(master.audio_telemetry().eos_padding_samples, 5);
    }

    #[test]
    fn runtime_reuses_per_source_mix_and_plan_scratch() {
        let active = input(1);
        let inactive = input(2);
        let mut master = audio_test_master(&[(active, 0.1), (inactive, 0.2)], 2);
        let active_planes = master.scratch.rendered[&active][0].as_ptr();
        let inactive_planes = master.scratch.rendered[&inactive][0].as_ptr();
        let mix = master.scratch.mix[0].as_ptr();
        let plan_capacity = master.scratch.plans.capacity();

        for frame in 0..2 {
            assert!(master.service_next_frame().unwrap());
            master
                .render_frame_audio(&frame_result(frame, active, None))
                .unwrap();
        }

        assert_eq!(master.scratch.rendered[&active][0].as_ptr(), active_planes);
        assert_eq!(
            master.scratch.rendered[&inactive][0].as_ptr(),
            inactive_planes
        );
        assert_eq!(master.scratch.mix[0].as_ptr(), mix);
        assert_eq!(master.scratch.plans.capacity(), plan_capacity);
    }

    #[test]
    fn audio_mix_plan_maps_cut_and_exact_fade_interval_endpoints() {
        let old = input(1);
        let new = input(2);
        assert_eq!(
            native_audio_mix_plan(ProgramFrame {
                primary: old,
                secondary: Some(new),
                transition_kind: Some(SwitcherTransitionKind::Fade),
                mix_numerator: 2,
                mix_denominator: 4,
                mix_start_numerator: 2,
                mix_end_numerator: 3,
            })
            .unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(2, 1, 4).unwrap(),
                secondary: Some((new, SourceGain::new(2, 3, 4).unwrap())),
            }
        );
        assert_eq!(
            native_audio_mix_plan(ProgramFrame {
                primary: new,
                secondary: None,
                transition_kind: None,
                mix_numerator: u32::MAX,
                mix_denominator: 0,
                mix_start_numerator: u32::MAX,
                mix_end_numerator: u32::MAX,
            })
            .unwrap(),
            NativeAudioMixPlan {
                primary: new,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );
        assert!(
            native_audio_mix_plan(ProgramFrame {
                primary: old,
                secondary: Some(new),
                transition_kind: Some(SwitcherTransitionKind::Fade),
                mix_numerator: 1,
                mix_denominator: 0,
                mix_start_numerator: 1,
                mix_end_numerator: 1,
            })
            .is_err()
        );
        assert_eq!(
            native_audio_mix_plan(ProgramFrame {
                primary: old,
                secondary: Some(old),
                transition_kind: Some(SwitcherTransitionKind::Fade),
                mix_numerator: u32::MAX,
                mix_denominator: 0,
                mix_start_numerator: u32::MAX,
                mix_end_numerator: u32::MAX,
            })
            .unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );
    }

    #[test]
    fn fade_to_black_video_plan_renders_the_exact_interval_endpoint() {
        let old = input(1);
        let new = input(2);
        let mut switcher = SwitcherState::new(vec![old, new], old, new).unwrap();
        switcher.request_fade_to_black(true, 4).unwrap();

        let first = native_fade_to_black_plan(switcher.fade_to_black_frame()).unwrap();
        assert_eq!(first.start().numerator(), 0);
        assert_eq!(first.start().denominator(), 65_535);
        assert_eq!(first.end().numerator(), 16_383);
        assert_eq!(first.end().denominator(), 65_535);
        assert_eq!(first.progress(), CompositorFadeToBlackPosition::BLACK);

        let _ = switcher.advance_frame_events();
        switcher.request_fade_to_black(false, 2).unwrap();
        let reverse = native_fade_to_black_plan(switcher.fade_to_black_frame()).unwrap();
        assert_eq!(reverse.start().numerator(), 16_383);
        assert_eq!(reverse.end().numerator(), 8_192);
        assert_eq!(reverse.progress(), CompositorFadeToBlackPosition::BLACK);
    }

    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn fade_to_black_audio_uses_master_sample_endpoint_convention() {
        let old = input(1);
        let new = input(2);
        let mut switcher = SwitcherState::new(vec![old, new], old, new).unwrap();
        switcher.request_fade_to_black(true, 2).unwrap();
        let forward = switcher.fade_to_black_frame();
        let mut planes = vec![vec![1.0; 4], vec![0.5; 4]];

        apply_fade_to_black_audio(&mut planes, 4, forward);

        let end_gain = f64::from(65_535 - 32_767) / 65_535.0;
        let expected = std::array::from_fn::<_, 4, _>(|sample| {
            let sample = u32::try_from(sample + 1).unwrap();
            (1.0 + (end_gain - 1.0) * f64::from(sample) / 4.0) as f32
        });
        for (actual, expected) in planes[0].iter().zip(expected) {
            assert!((actual - expected).abs() < 1.0e-6);
        }
        for (actual, expected) in planes[1].iter().zip(expected) {
            assert!((actual - expected * 0.5).abs() < 1.0e-6);
        }

        let _ = switcher.advance_frame_events();
        switcher.request_fade_to_black(false, 1).unwrap();
        let mut reverse = vec![vec![1.0; 4]];
        apply_fade_to_black_audio(&mut reverse, 4, switcher.fade_to_black_frame());
        assert!(reverse[0].windows(2).all(|samples| samples[0] < samples[1]));
        assert_sample_exact(reverse[0][3], 1.0);
    }

    #[test]
    fn native_master_output_applies_fade_to_black_after_program_mix() {
        let active = input(1);
        let preview = input(2);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, active);
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(active, 1.0)], 2);
        master.realize_project_audio(&plan).unwrap();
        let mut switcher = SwitcherState::new(vec![active, preview], active, preview).unwrap();
        switcher.request_fade_to_black(true, 1).unwrap();

        assert!(master.service_next_frame().unwrap());
        let mut first = frame_result(0, active, None);
        first.fade_to_black = switcher.fade_to_black_frame();
        let fading = master.render_project_frame_audio(&first, &plan).unwrap();
        assert!(fading.plane(0).unwrap()[0] < 1.0);
        assert_sample_exact(fading.plane(0).unwrap()[fading.sample_count() - 1], 0.0);

        let _ = switcher.advance_frame_events();
        assert!(master.service_next_frame().unwrap());
        let mut second = frame_result(1, active, None);
        second.fade_to_black = switcher.fade_to_black_frame();
        let black = master.render_project_frame_audio(&second, &plan).unwrap();
        assert!(black.plane(0).unwrap().iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn native_master_keeps_unfaded_audio_for_outputs_excluded_from_fade_to_black() {
        let active = input(1);
        let preview = input(2);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, active);
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(active, 1.0)], 2);
        master.realize_project_audio(&plan).unwrap();
        let mut switcher = SwitcherState::new(vec![active, preview], active, preview).unwrap();
        switcher.request_fade_to_black(true, 1).unwrap();

        // Every output fades: no unfaded mix is kept.
        assert!(master.service_next_frame().unwrap());
        let mut first = frame_result(0, active, None);
        first.fade_to_black = switcher.fade_to_black_frame();
        let _ = master.render_project_frame_audio(&first, &plan).unwrap();
        assert!(master.take_live_audio().is_none());

        // An excluded output hears the mix before the fade while the faded
        // block reaches silence.
        let _ = switcher.advance_frame_events();
        assert!(master.service_next_frame().unwrap());
        let mut second = frame_result(1, active, None);
        second.fade_to_black = switcher.fade_to_black_frame();
        second.fade_to_black_excluded_outputs = vec![output(7)];
        let black = master.render_project_frame_audio(&second, &plan).unwrap();
        assert!(black.plane(0).unwrap().iter().all(|sample| *sample == 0.0));
        let live = master.take_live_audio().unwrap();
        assert_eq!(live.sample_count(), black.sample_count());
        assert!(
            live.plane(0)
                .unwrap()
                .iter()
                .all(|sample| (*sample - 1.0).abs() < 1.0e-6)
        );
        assert!(master.take_live_audio().is_none());
    }

    #[test]
    fn group_mute_and_fader_reach_member_strips_in_native_mixers() {
        let source = input(1);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, source);
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(source, 1.0)], 4);
        master.realize_project_audio(&plan).unwrap();
        let group = fm_model::AudioGroupNumber::new(3).unwrap();

        master
            .apply_audio_mixer_update(&fm_engine::EngineAudioMixerUpdate::Membership {
                input: source,
                group: Some(group),
            })
            .unwrap();
        assert_eq!(
            master.mixer.input_state(source).unwrap().group,
            Some(native_mixer_group(group))
        );
        assert_eq!(
            master.pending_mixer.input_state(source).unwrap().group,
            Some(native_mixer_group(group))
        );
        master
            .apply_audio_mixer_update(&fm_engine::EngineAudioMixerUpdate::GroupLevel {
                group,
                state: fm_engine::EngineAudioGroupState {
                    gain_millidb: 0,
                    muted: true,
                },
            })
            .unwrap();
        // The group mute ramps down within the block (240 samples), then the
        // member is silent although its own strip is unmuted at unity.
        assert!(master.service_next_frame().unwrap());
        let muted = master
            .render_project_frame_audio(&frame_result(0, source, None), &plan)
            .unwrap();
        assert!(
            muted.plane(0).unwrap()[LIVE_INPUT_GAIN_RAMP_SAMPLES..]
                .iter()
                .all(|sample| *sample == 0.0)
        );
        assert!(!master.mixer.input_state(source).unwrap().muted);

        // Unmuting at -6 dB makes the member play at the group gain.
        master
            .apply_audio_mixer_update(&fm_engine::EngineAudioMixerUpdate::GroupLevel {
                group,
                state: fm_engine::EngineAudioGroupState {
                    gain_millidb: -6_000,
                    muted: false,
                },
            })
            .unwrap();
        assert!(master.service_next_frame().unwrap());
        let unmuted = master
            .render_project_frame_audio(&frame_result(1, source, None), &plan)
            .unwrap();
        let expected = 10.0_f32.powf(-6.0 / 20.0);
        let sample = *unmuted.plane(0).unwrap().last().unwrap();
        assert!((sample - expected).abs() < 1.0e-4, "{sample} != {expected}");

        assert!(matches!(
            master.apply_audio_mixer_update(&fm_engine::EngineAudioMixerUpdate::Membership {
                input: input(99),
                group: Some(group),
            }),
            Err(NativeMasterError::MissingAudioRoute { input: missing }) if missing == input(99)
        ));
    }

    #[test]
    fn an_output_on_an_aux_bus_hears_that_bus_instead_of_master() {
        let host = input(1);
        let stage = fm_model::AuxBusNumber::new(2).unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, host);
        add_output(&mut project, output(7));
        assert!(project.set_output_aux_bus(output(7), Some(stage)));
        // The strip feeds bus B only: off Master.
        let aux_only = InputAudioStripState {
            sends: fm_model::AudioSends::MASTER
                .with_master(false)
                .with_aux(stage, true),
            follow_video: false,
            ..InputAudioStripState::default()
        };
        assert!(project.set_input_audio_strip(host, aux_only));
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(host, 1.0)], 4);
        master.realize_project_audio(&plan).unwrap();

        assert!(master.service_next_frame().unwrap());
        let program = master
            .render_project_frame_audio(&frame_result(0, host, None), &plan)
            .unwrap();
        assert!(
            program
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| *sample == 0.0)
        );
        let overrides = master.take_override_audio();
        assert_eq!(overrides.len(), 1);
        assert_eq!(overrides[0].0, output(7));
        assert_eq!(overrides[0].1.sample_count(), program.sample_count());
        assert!(
            overrides[0]
                .1
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| (*sample - 1.0).abs() < 1.0e-6)
        );

        // A live bus fader moves the output's audio and leaves Master alone.
        master
            .apply_audio_mixer_update(&fm_engine::EngineAudioMixerUpdate::AuxBusLevel {
                bus: stage,
                state: fm_engine::EngineAudioGroupState {
                    gain_millidb: -6_000,
                    muted: false,
                },
            })
            .unwrap();
        assert!(master.service_next_frame().unwrap());
        let _ = master
            .render_project_frame_audio(&frame_result(1, host, None), &plan)
            .unwrap();
        let expected = 10.0_f32.powf(-6.0 / 20.0);
        let sample = *master.take_override_audio()[0]
            .1
            .plane(0)
            .unwrap()
            .last()
            .unwrap();
        assert!((sample - expected).abs() < 1.0e-4, "{sample} != {expected}");

        // Back on Master as well, the strip reaches Program; an output moved
        // back to Master hears Program.
        let both = InputAudioStripState {
            sends: fm_model::AudioSends::MASTER.with_aux(stage, true),
            ..aux_only
        };
        master.set_input_audio_strip(host, both).unwrap();
        plan.set_input_audio_strip(host, both).unwrap();
        plan.set_output_aux_bus(output(7), None);
        assert!(master.service_next_frame().unwrap());
        let program = master
            .render_project_frame_audio(&frame_result(2, host, None), &plan)
            .unwrap();
        assert!(
            program
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| (*sample - 1.0).abs() < 1.0e-6)
        );
        assert!(master.take_override_audio().is_empty());
    }

    #[test]
    fn an_output_mix_minus_leaves_one_strip_out_of_its_aux_feed() {
        let host = input(1);
        let guest = input(2);
        let stage = fm_model::AuxBusNumber::new(2).unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, host);
        add_leaf(&mut project, guest);
        add_output(&mut project, output(7));
        assert!(project.set_output_aux_bus(output(7), Some(stage)));
        assert!(project.set_output_mix_minus(output(7), Some(guest)));
        let aux_only = InputAudioStripState {
            sends: fm_model::AudioSends::MASTER
                .with_master(false)
                .with_aux(stage, true),
            follow_video: false,
            ..InputAudioStripState::default()
        };
        assert!(project.set_input_audio_strip(host, aux_only));
        assert!(project.set_input_audio_strip(guest, aux_only));
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(host, 0.25), (guest, 0.125)], 4);
        master.realize_project_audio(&plan).unwrap();

        assert!(master.service_next_frame().unwrap());
        let program = master
            .render_project_frame_audio(&frame_result(0, host, None), &plan)
            .unwrap();
        assert!(
            program
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| *sample == 0.0)
        );
        let overrides = master.take_override_audio();
        assert_eq!(overrides.len(), 1);
        assert_eq!(overrides[0].0, output(7));
        // The guest's 0.125 is left out of the feed; the host's 0.25 stays,
        // and Program is untouched.
        assert!(
            overrides[0]
                .1
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| (*sample - 0.25).abs() < 1.0e-6)
        );

        // Clearing the mix-minus restores the full bus feed.
        plan.set_output_mix_minus(output(7), None);
        assert!(master.service_next_frame().unwrap());
        let _ = master
            .render_project_frame_audio(&frame_result(1, host, None), &plan)
            .unwrap();
        let sample = *master.take_override_audio()[0]
            .1
            .plane(0)
            .unwrap()
            .last()
            .unwrap();
        assert!((sample - 0.375).abs() < 1.0e-6, "{sample} != 0.375");
    }

    #[test]
    fn aux_send_level_and_tap_scale_the_bus() {
        let host = input(1);
        let stage = fm_model::AuxBusNumber::new(2).unwrap();
        // A strip at -6 dB, off Master, sending bus B at -6 dB: the bus
        // hears the send alone (about 0.501) with a pre-fader tap and the
        // strip fader times the send (about 0.251) with a post-fader one.
        for (tap, expected) in [
            (fm_model::SendTap::PreFader, 10.0_f32.powf(-6.0 / 20.0)),
            (fm_model::SendTap::PostFader, 10.0_f32.powf(-12.0 / 20.0)),
        ] {
            let mut project = native_plan_project(4, 2);
            add_leaf(&mut project, host);
            add_output(&mut project, output(7));
            assert!(project.set_output_aux_bus(output(7), Some(stage)));
            let strip_state = InputAudioStripState {
                gain: InputGainMilliDb::new(-6_000).unwrap(),
                sends: fm_model::AudioSends::MASTER
                    .with_master(false)
                    .with_aux_send(
                        stage,
                        fm_model::BusSendState {
                            enabled: true,
                            level_millidb: -6_000,
                            tap,
                        },
                    ),
                follow_video: false,
                ..InputAudioStripState::default()
            };
            assert!(project.set_input_audio_strip(host, strip_state));
            let plan =
                NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
            let mut master = audio_test_master(&[(host, 1.0)], 4);
            master.realize_project_audio(&plan).unwrap();
            assert!(master.service_next_frame().unwrap());
            let _ = master
                .render_project_frame_audio(&frame_result(0, host, None), &plan)
                .unwrap();
            let sample = *master.take_override_audio()[0]
                .1
                .plane(0)
                .unwrap()
                .last()
                .unwrap();
            assert!((sample - expected).abs() < 1.0e-4, "{tap:?}: {sample}");
        }
    }

    #[test]
    fn wipe_audio_mix_plan_has_explicit_endpoints() {
        let old = input(1);
        let new = input(2);
        let plan = |start, end| {
            native_audio_mix_plan(ProgramFrame {
                primary: old,
                secondary: Some(new),
                transition_kind: Some(SwitcherTransitionKind::Wipe),
                mix_numerator: start,
                mix_denominator: 2,
                mix_start_numerator: start,
                mix_end_numerator: end,
            })
            .unwrap()
        };

        assert_eq!(
            plan(0, 1),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(2, 1, 2).unwrap(),
                secondary: Some((new, SourceGain::new(0, 1, 2).unwrap())),
            }
        );
        assert_eq!(
            plan(1, 2),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(1, 0, 2).unwrap(),
                secondary: Some((new, SourceGain::new(1, 2, 2).unwrap())),
            }
        );
    }

    #[test]
    fn wipe_t_bar_audio_plan_holds_reverses_and_reaches_manual_endpoints() {
        let old = input(1);
        let new = input(2);
        let mut switcher = SwitcherState::new(vec![old, new], old, new).unwrap();
        switcher
            .apply(SwitcherCommand::StartTBar {
                kind: SwitcherTransitionKind::Wipe,
            })
            .unwrap();
        switcher
            .apply(SwitcherCommand::SetTBarPosition(
                TBarPosition::new(8_000).unwrap(),
            ))
            .unwrap();
        assert_eq!(
            native_audio_mix_plan(switcher.program_frame()).unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(10_000, 2_000, 10_000).unwrap(),
                secondary: Some((new, SourceGain::new(0, 8_000, 10_000).unwrap())),
            }
        );

        assert_eq!(switcher.advance_frame_events(), []);
        assert_eq!(
            native_audio_mix_plan(switcher.program_frame()).unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(2_000, 2_000, 10_000).unwrap(),
                secondary: Some((new, SourceGain::new(8_000, 8_000, 10_000).unwrap())),
            }
        );

        switcher
            .apply(SwitcherCommand::SetTBarPosition(
                TBarPosition::new(2_500).unwrap(),
            ))
            .unwrap();
        assert_eq!(
            native_audio_mix_plan(switcher.program_frame()).unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(2_000, 7_500, 10_000).unwrap(),
                secondary: Some((new, SourceGain::new(8_000, 2_500, 10_000).unwrap())),
            }
        );

        assert_eq!(switcher.advance_frame_events(), []);
        switcher
            .apply(SwitcherCommand::SetTBarPosition(TBarPosition::END))
            .unwrap();
        assert_eq!(
            native_audio_mix_plan(switcher.program_frame()).unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(7_500, 0, 10_000).unwrap(),
                secondary: Some((new, SourceGain::new(2_500, 10_000, 10_000).unwrap())),
            }
        );

        switcher.apply(SwitcherCommand::CommitTBar).unwrap();
        assert_eq!(
            native_audio_mix_plan(switcher.program_frame()).unwrap(),
            NativeAudioMixPlan {
                primary: new,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );
    }

    #[test]
    fn slide_and_zoom_audio_crossfade_while_stinger_fails_explicitly() {
        let old = input(1);
        let new = input(2);
        let program = |transition_kind| ProgramFrame {
            primary: old,
            secondary: Some(new),
            transition_kind,
            mix_numerator: 0,
            mix_denominator: 1,
            mix_start_numerator: 0,
            mix_end_numerator: 1,
        };

        assert_eq!(
            native_audio_mix_plan(program(Some(SwitcherTransitionKind::Slide))).unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(1, 0, 1).unwrap(),
                secondary: Some((new, SourceGain::new(0, 1, 1).unwrap())),
            }
        );

        assert_eq!(
            native_audio_mix_plan(program(Some(SwitcherTransitionKind::Zoom))).unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(1, 0, 1).unwrap(),
                secondary: Some((new, SourceGain::new(0, 1, 1).unwrap())),
            }
        );

        let stinger = SwitcherTransitionKind::Stinger(fm_switcher::StingerSlotId::new(1).unwrap());
        let Err(NativeMasterError::UnsupportedAudioTransition(actual)) =
            native_audio_mix_plan(program(Some(stinger)))
        else {
            panic!("expected unsupported audio transition {stinger:?}");
        };
        assert_eq!(actual, stinger);
        assert!(matches!(
            native_audio_mix_plan(program(None)),
            Err(NativeMasterError::MissingAudioTransitionKind)
        ));
    }

    #[test]
    fn configured_stinger_audio_policies_switch_base_at_the_video_cut() {
        let program = input(1);
        let preview = input(2);
        let media = input(3);
        let slot = fm_switcher::StingerSlotId::new(1).unwrap();
        let frame = |frame_index| ProgramFrame {
            primary: program,
            secondary: Some(preview),
            transition_kind: Some(SwitcherTransitionKind::Stinger(slot)),
            mix_numerator: frame_index,
            mix_denominator: 4,
            mix_start_numerator: frame_index,
            mix_end_numerator: frame_index + 1,
        };
        let compile = |audio_policy| {
            let mut project = native_plan_project(4, 2);
            for source in [program, preview, media] {
                add_leaf(&mut project, source);
            }
            project.add_stinger(StingerConfig::new(
                StingerSlotNumber::new(1).unwrap(),
                media,
                true,
                2,
                audio_policy,
                fm_model::StingerMissingMediaFallback::Cut,
            ));
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap()
        };

        let muted = compile(fm_model::StingerAudioPolicy::Muted);
        assert_eq!(
            native_project_audio_mix_plan(&muted, frame(1)).unwrap(),
            NativeAudioMixPlan {
                primary: program,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );
        assert_eq!(
            native_project_audio_mix_plan(&muted, frame(2)).unwrap(),
            NativeAudioMixPlan {
                primary: preview,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );

        let only = compile(fm_model::StingerAudioPolicy::StingerOnly);
        assert_eq!(
            native_project_audio_mix_plan(&only, frame(1)).unwrap(),
            NativeAudioMixPlan {
                primary: program,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );
        assert_eq!(
            native_project_audio_mix_plan(&only, frame(2)).unwrap(),
            NativeAudioMixPlan {
                primary: preview,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );

        let mixed = compile(fm_model::StingerAudioPolicy::MixWithProgram);
        assert_eq!(
            native_project_audio_mix_plan(&mixed, frame(1)).unwrap(),
            NativeAudioMixPlan {
                primary: program,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );
        assert_eq!(
            native_project_audio_mix_plan(&mixed, frame(2)).unwrap(),
            NativeAudioMixPlan {
                primary: preview,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );
    }

    #[test]
    fn native_master_realizes_each_configured_stinger_audio_policy() {
        let program = input(1);
        let preview = input(2);
        let media = input(3);
        let slot = fm_switcher::StingerSlotId::new(1).unwrap();
        let render = |audio_policy, frame_index| {
            let mut project = native_plan_project(4, 2);
            for source in [program, preview, media] {
                add_leaf(&mut project, source);
            }
            project.add_stinger(StingerConfig::new(
                StingerSlotNumber::new(1).unwrap(),
                media,
                true,
                2,
                audio_policy,
                fm_model::StingerMissingMediaFallback::Cut,
            ));
            let project =
                NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
            let mut master = audio_test_master(&[(program, 0.1), (preview, 0.2), (media, 0.4)], 1);
            master.realize_project_audio(&project).unwrap();
            if audio_policy != fm_model::StingerAudioPolicy::Muted {
                master.stinger_audio = Some(NativeStingerAudioPlayback {
                    masters: BTreeMap::from([(
                        media,
                        Box::new(audio_test_master(&[(media, 0.4)], 1)),
                    )]),
                    silent_inputs: BTreeSet::new(),
                    active_trigger: None,
                    ready: None,
                });
            }
            let mut rendered = 0.0;
            for current in 0..=frame_index {
                let frame = frame_result_with_transition_interval(
                    u64::from(current),
                    program,
                    Some(preview),
                    Some(SwitcherTransitionKind::Stinger(slot)),
                    current,
                    4,
                    current,
                    current + 1,
                );
                assert!(master.service_project_next_frame(&frame, &project).unwrap());
                rendered = master
                    .render_project_frame_audio(&frame, &project)
                    .unwrap()
                    .plane(0)
                    .unwrap()[0];
            }
            rendered
        };
        let assert_close = |actual: f32, expected: f32| {
            assert!((actual - expected).abs() < 1.0e-6, "{actual} != {expected}");
        };

        assert_close(render(fm_model::StingerAudioPolicy::Muted, 1), 0.1);
        assert_close(render(fm_model::StingerAudioPolicy::Muted, 2), 0.2);
        assert_close(render(fm_model::StingerAudioPolicy::StingerOnly, 1), 0.4);
        assert_close(render(fm_model::StingerAudioPolicy::StingerOnly, 2), 0.4);
        assert_close(render(fm_model::StingerAudioPolicy::MixWithProgram, 1), 0.5);
        assert_close(render(fm_model::StingerAudioPolicy::MixWithProgram, 2), 0.6);
    }

    #[test]
    fn a_stinger_clip_joins_program_ahead_of_the_master_chain_by_policy() {
        let format = mono_audio_format();
        let clock = ClockDomainId::new(NonZeroU128::new(9).unwrap());
        let clip = audio_block(0, 0, &[0.8], &format, clock);
        let silence = vec![vec![0.0]];
        let insert = |policy, clip| stinger_insert(policy, clip, &silence, 1, &format).unwrap();
        assert!(insert(ModelStingerAudioPolicy::Muted, Some(&clip)).is_none());
        assert!(insert(ModelStingerAudioPolicy::MixWithProgram, None).is_none());
        let mixed = insert(ModelStingerAudioPolicy::MixWithProgram, Some(&clip)).unwrap();
        assert!(!mixed.replace);
        assert_eq!(mixed.planes, clip.planes());
        let only = insert(ModelStingerAudioPolicy::StingerOnly, Some(&clip)).unwrap();
        assert!(only.replace);
        assert_eq!(only.planes, clip.planes());
        let silent = insert(ModelStingerAudioPolicy::StingerOnly, None).unwrap();
        assert!(silent.replace);
        assert_eq!(silent.planes, silence.as_slice());
        // A clip of another length is refused.
        assert!(
            stinger_insert(
                ModelStingerAudioPolicy::MixWithProgram,
                Some(&clip),
                &silence,
                2,
                &format
            )
            .is_err()
        );
    }

    #[test]
    fn clip_local_stinger_audio_reanchors_fractional_cadence_to_trigger_frame() {
        let program = input(1);
        let preview = input(2);
        let media = input(3);
        let slot = fm_switcher::StingerSlotId::new(1).unwrap();
        let rate = FrameRate::new(60_000, 1_001).unwrap();
        let mut project = native_plan_project(4, 2);
        for source in [program, preview, media] {
            add_leaf(&mut project, source);
        }
        project.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(1).unwrap(),
            media,
            true,
            1,
            fm_model::StingerAudioPolicy::StingerOnly,
            fm_model::StingerMissingMediaFallback::Cut,
        ));
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(program, 0.1), (preview, 0.2), (media, 0.4)], 2);
        master.frame_rate = rate;
        master.realize_project_audio(&project).unwrap();
        let mut clip = audio_test_master(&[(media, 0.4)], 2);
        clip.frame_rate = rate;
        master.stinger_audio = Some(NativeStingerAudioPlayback {
            masters: BTreeMap::from([(media, Box::new(clip))]),
            silent_inputs: BTreeSet::new(),
            active_trigger: None,
            ready: None,
        });

        let idle = frame_result(0, program, None);
        assert!(master.service_project_next_frame(&idle, &project).unwrap());
        assert_eq!(
            master
                .render_project_frame_audio(&idle, &project)
                .unwrap()
                .sample_count(),
            800
        );

        let stinger = frame_result_with_transition_interval(
            1,
            program,
            Some(preview),
            Some(SwitcherTransitionKind::Stinger(slot)),
            0,
            2,
            0,
            1,
        );
        assert!(
            master
                .service_project_next_frame(&stinger, &project)
                .unwrap()
        );
        let rendered = master
            .render_project_frame_audio(&stinger, &project)
            .unwrap();
        assert_eq!(rendered.sample_count(), 801);
        assert!(
            rendered
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| (*sample - 0.4).abs() < 1.0e-6)
        );
    }

    #[test]
    fn stinger_audio_services_only_selected_media_and_reports_aggregate_retention() {
        let program = input(1);
        let preview = input(2);
        let selected = input(3);
        let unrelated = input(4);
        let slot = fm_switcher::StingerSlotId::new(1).unwrap();
        let mut project = native_plan_project(4, 2);
        for source in [program, preview, selected, unrelated] {
            add_leaf(&mut project, source);
        }
        project.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(1).unwrap(),
            selected,
            true,
            1,
            fm_model::StingerAudioPolicy::StingerOnly,
            fm_model::StingerMissingMediaFallback::Cut,
        ));
        project.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(2).unwrap(),
            unrelated,
            true,
            1,
            fm_model::StingerAudioPolicy::StingerOnly,
            fm_model::StingerMissingMediaFallback::Cut,
        ));
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(
            &[
                (program, 0.1),
                (preview, 0.2),
                (selected, 0.3),
                (unrelated, 0.4),
            ],
            1,
        );
        master.realize_project_audio(&project).unwrap();
        let mut selected_master = audio_test_master(&[(selected, 0.3)], 1);
        selected_master.collect_output = false;
        let mut unrelated_master = audio_test_master(&[(unrelated, 0.4)], 1);
        unrelated_master.collect_output = false;
        master.stinger_audio = Some(NativeStingerAudioPlayback {
            masters: BTreeMap::from([
                (selected, Box::new(selected_master)),
                (unrelated, Box::new(unrelated_master)),
            ]),
            silent_inputs: BTreeSet::new(),
            active_trigger: None,
            ready: None,
        });
        assert!(master.retained_blocks() > master.retained_charge().blocks);

        let frame = frame_result_with_transition_interval(
            0,
            program,
            Some(preview),
            Some(SwitcherTransitionKind::Stinger(slot)),
            0,
            2,
            0,
            1,
        );
        assert!(master.service_project_next_frame(&frame, &project).unwrap());
        master.render_project_frame_audio(&frame, &project).unwrap();

        let playback = master.stinger_audio.as_ref().unwrap();
        assert_eq!(playback.masters[&selected].expected_next_frame(), 1);
        assert_eq!(playback.masters[&unrelated].expected_next_frame(), 0);
        assert_eq!(playback.masters[&selected].sink_len(), 0);
        assert_eq!(playback.masters[&unrelated].sink_len(), 0);
        assert_eq!(master.sink_len(), 1);
    }

    #[test]
    fn native_master_reserves_hot_stinger_budget_without_rebuilding_ordinary_cursor() {
        let program = input(1);
        let preview = input(2);
        let media = input(3);
        let slot = fm_switcher::StingerSlotId::new(1).unwrap();
        let mut project = native_plan_project(4, 2);
        for source in [program, preview, media] {
            add_leaf(&mut project, source);
        }
        project.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(1).unwrap(),
            media,
            true,
            1,
            fm_model::StingerAudioPolicy::StingerOnly,
            fm_model::StingerMissingMediaFallback::Cut,
        ));
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let clock = ClockDomainId::new(NonZeroU128::new(9).unwrap());
        let resolved = [program, preview, media].map(|input| NativeResolvedSource::RetainedFrame {
            input,
            frame: retained_frame(clock, 0, 0),
        });
        let limits = NativeAudioLimits::default();
        let mut master = NativeMasterRuntime::preflight_project_local_blocking(
            None,
            &resolved,
            &project,
            &mono_audio_format(),
            FrameRate::new(25, 1).unwrap(),
            clock,
            0,
            limits,
        )
        .unwrap();
        let (ordinary_limits, _) = partition_native_audio_limits(limits, true).unwrap();
        assert_eq!(master.limits, ordinary_limits);
        let playback = master.stinger_audio.as_ref().unwrap();
        assert!(playback.masters.is_empty());
        assert_eq!(playback.silent_inputs, BTreeSet::from([media]));

        let frame = frame_result_with_transition_interval(
            0,
            program,
            Some(preview),
            Some(SwitcherTransitionKind::Stinger(slot)),
            0,
            2,
            0,
            1,
        );
        assert!(master.service_project_next_frame(&frame, &project).unwrap());
        let rendered = master.render_project_frame_audio(&frame, &project).unwrap();
        assert!(
            rendered
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| *sample == 0.0)
        );
        assert_eq!(master.expected_next_frame(), 1);

        let mut replacement_project = native_plan_project(4, 2);
        for source in [program, preview, media] {
            add_leaf(&mut replacement_project, source);
        }
        let replacement_project =
            NativeProjectPlan::compile(&replacement_project, NativeProjectLimits::default())
                .unwrap();
        let replacement = NativeStingerAudioRuntime::preflight_project_local_blocking(
            None,
            &resolved,
            &replacement_project,
            &mono_audio_format(),
            FrameRate::new(25, 1).unwrap(),
            clock,
            limits,
        )
        .unwrap();
        let retired = master.replace_stinger_audio(replacement);
        assert_eq!(master.expected_next_frame(), 1);
        assert_eq!(master.sink_len(), 1);
        assert!(master.stinger_audio.is_none());
        assert!(retired.playback.is_some());
        assert!(master.retained_blocks() <= limits.max_retained_blocks);
        assert!(master.retained_samples() <= limits.max_retained_samples);
        assert!(master.retained_bytes() <= limits.max_retained_bytes);
    }

    #[test]
    fn reserved_hot_stinger_audio_budget_still_admits_maximum_silent_sources() {
        let clock = ClockDomainId::new(NonZeroU128::new(19).unwrap());
        let mut project = native_plan_project(4, 2);
        let resolved = (1..=NativeSourceLimits::DEFAULT_MAX_MEDIA_INPUTS)
            .map(|number| {
                let source = input(u128::try_from(number).unwrap());
                add_leaf(&mut project, source);
                NativeResolvedSource::RetainedFrame {
                    input: source,
                    frame: retained_frame(clock, 0, 0),
                }
            })
            .collect::<Vec<_>>();
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let limits = NativeAudioLimits::default();
        let master = NativeMasterRuntime::preflight_project_local_blocking(
            None,
            &resolved,
            &project,
            &mono_audio_format(),
            FrameRate::new(25, 1).unwrap(),
            clock,
            0,
            limits,
        )
        .unwrap();
        assert_eq!(
            master.sources.len(),
            NativeSourceLimits::DEFAULT_MAX_MEDIA_INPUTS
        );
        assert_eq!(
            master.limits,
            partition_native_audio_limits(limits, true).unwrap().0
        );
    }

    #[test]
    fn fade_to_black_revision_change_does_not_restart_stinger_audio() {
        let program = input(1);
        let preview = input(2);
        let media = input(3);
        let slot = fm_switcher::StingerSlotId::new(1).unwrap();
        let mut project = native_plan_project(4, 2);
        for source in [program, preview, media] {
            add_leaf(&mut project, source);
        }
        project.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(1).unwrap(),
            media,
            true,
            1,
            fm_model::StingerAudioPolicy::StingerOnly,
            fm_model::StingerMissingMediaFallback::Cut,
        ));
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(program, 0.1), (preview, 0.2), (media, 0.4)], 1);
        master.realize_project_audio(&project).unwrap();
        master.stinger_audio = Some(NativeStingerAudioPlayback {
            masters: BTreeMap::from([(media, Box::new(audio_test_master(&[(media, 0.4)], 1)))]),
            silent_inputs: BTreeSet::new(),
            active_trigger: None,
            ready: None,
        });
        let first = frame_result_with_transition_interval(
            0,
            program,
            Some(preview),
            Some(SwitcherTransitionKind::Stinger(slot)),
            0,
            2,
            0,
            1,
        );
        assert!(master.service_project_next_frame(&first, &project).unwrap());
        master.render_project_frame_audio(&first, &project).unwrap();

        let mut switcher = SwitcherState::new(vec![program, preview], program, preview).unwrap();
        switcher.request_fade_to_black(true, 1).unwrap();
        let mut second = frame_result_with_transition_interval(
            1,
            program,
            Some(preview),
            Some(SwitcherTransitionKind::Stinger(slot)),
            1,
            2,
            1,
            2,
        );
        second.revision = Revision::new(1);
        second.runtime_generation = RuntimeGeneration::new(1);
        second.fade_to_black = switcher.fade_to_black_frame();

        assert!(
            master
                .service_project_next_frame(&second, &project)
                .unwrap()
        );
        let rendered = master
            .render_project_frame_audio(&second, &project)
            .unwrap();
        let samples = rendered.plane(0).unwrap();
        assert!(samples[0] < 0.4);
        assert!(samples[0] > 0.0);
        assert!(samples[samples.len() - 1].abs() < 1.0e-7);
        assert_eq!(
            master.stinger_audio.as_ref().unwrap().masters[&media].expected_next_frame(),
            2
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn engine_ticks_propagate_automatic_and_manual_intervals_to_audio_plans() {
        let old = input(1);
        let new = input(2);
        let inputs = [old, new];
        let frame_rate = FrameRate::new(25, 1).unwrap();
        let clock_domain = EngineClockDomainId::new(NonZeroU128::new(99).unwrap());
        let show = || {
            ShowState::new(
                "interval propagation",
                inputs
                    .iter()
                    .copied()
                    .map(|input| (input, format!("Input {input}")))
                    .collect(),
                old,
                new,
            )
            .unwrap()
        };

        let mut fade = Engine::new(show(), frame_rate, clock_domain);
        fade.execute(
            CommandEnvelope::new(
                "fade-command",
                IdempotencyKey::new("fade-intervals"),
                EngineCommand::Fade { duration_frames: 2 },
            ),
            0,
        )
        .unwrap();
        let first = native_audio_mix_plan(fade.tick().unwrap().program).unwrap();
        let second = native_audio_mix_plan(fade.tick().unwrap().program).unwrap();
        let after = native_audio_mix_plan(fade.tick().unwrap().program).unwrap();
        assert_eq!(
            first,
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(2, 1, 2).unwrap(),
                secondary: Some((new, SourceGain::new(0, 1, 2).unwrap())),
            }
        );
        assert_eq!(
            second,
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(1, 0, 2).unwrap(),
                secondary: Some((new, SourceGain::new(1, 2, 2).unwrap())),
            }
        );
        assert_eq!(
            after,
            NativeAudioMixPlan {
                primary: new,
                primary_gain: SourceGain::UNITY,
                secondary: None,
            }
        );

        let t_bar_frame = |end: u16| {
            let mut engine = Engine::new(show(), frame_rate, clock_domain);
            for (key, command) in [
                (
                    "manual-start",
                    EngineCommand::StartManualTransition {
                        kind: EngineManualTransitionKind::Fade,
                    },
                ),
                (
                    "manual-forward",
                    EngineCommand::SetManualTransitionPosition {
                        position: EngineManualTransitionPosition::new(8_000).unwrap(),
                    },
                ),
            ] {
                engine
                    .execute(
                        CommandEnvelope::new(key, IdempotencyKey::new(key), command),
                        0,
                    )
                    .unwrap();
                engine.tick().unwrap();
            }
            engine
                .execute(
                    CommandEnvelope::new(
                        "manual-end",
                        IdempotencyKey::new("manual-end"),
                        EngineCommand::SetManualTransitionPosition {
                            position: EngineManualTransitionPosition::new(end).unwrap(),
                        },
                    ),
                    0,
                )
                .unwrap();
            engine.tick().unwrap()
        };
        let held = native_audio_mix_plan(t_bar_frame(8_000).program).unwrap();
        let reversed = native_audio_mix_plan(t_bar_frame(2_500).program).unwrap();
        assert_eq!(
            held,
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(2_000, 2_000, 10_000).unwrap(),
                secondary: Some((new, SourceGain::new(8_000, 8_000, 10_000).unwrap())),
            }
        );
        assert_eq!(
            reversed,
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(2_000, 7_500, 10_000).unwrap(),
                secondary: Some((new, SourceGain::new(8_000, 2_500, 10_000).unwrap())),
            }
        );
    }

    #[test]
    fn manual_alpha_fade_engine_interval_reaches_native_video_and_audio_plans() {
        let old = input(1);
        let new = input(2);
        let frame_rate = FrameRate::new(25, 1).unwrap();
        let clock_domain = EngineClockDomainId::new(NonZeroU128::new(99).unwrap());
        let show = ShowState::new(
            "manual alpha",
            [old, new]
                .into_iter()
                .map(|input| (input, format!("Input {input}")))
                .collect(),
            old,
            new,
        )
        .unwrap();
        let mut engine = Engine::new(show, frame_rate, clock_domain);
        for (key, command) in [
            (
                "manual-alpha-start",
                EngineCommand::StartManualTransition {
                    kind: EngineManualTransitionKind::AlphaFade,
                },
            ),
            (
                "manual-alpha-forward",
                EngineCommand::SetManualTransitionPosition {
                    position: EngineManualTransitionPosition::new(8_000).unwrap(),
                },
            ),
        ] {
            engine
                .execute(
                    CommandEnvelope::new(key, IdempotencyKey::new(key), command),
                    0,
                )
                .unwrap();
            let _ = engine.tick().unwrap();
        }
        engine
            .execute(
                CommandEnvelope::new(
                    "manual-alpha-reverse",
                    IdempotencyKey::new("manual-alpha-reverse"),
                    EngineCommand::SetManualTransitionPosition {
                        position: EngineManualTransitionPosition::new(6_250).unwrap(),
                    },
                ),
                0,
            )
            .unwrap();
        let frame = engine.tick().unwrap().program;

        assert_eq!(
            native_audio_mix_plan(frame).unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(2_000, 3_750, 10_000).unwrap(),
                secondary: Some((new, SourceGain::new(8_000, 6_250, 10_000).unwrap())),
            }
        );
        assert_eq!(
            native_mix_plan(frame).unwrap().transition.kind(),
            TransitionKind::AlphaFade
        );
    }

    #[test]
    fn manual_slide_engine_interval_reaches_native_video_and_audio_plans() {
        let old = input(1);
        let new = input(2);
        let frame_rate = FrameRate::new(25, 1).unwrap();
        let clock_domain = EngineClockDomainId::new(NonZeroU128::new(99).unwrap());
        let show = ShowState::new(
            "manual slide",
            [old, new]
                .into_iter()
                .map(|input| (input, format!("Input {input}")))
                .collect(),
            old,
            new,
        )
        .unwrap();
        let mut engine = Engine::new(show, frame_rate, clock_domain);
        for (key, command) in [
            (
                "manual-slide-start",
                EngineCommand::StartManualTransition {
                    kind: EngineManualTransitionKind::Slide,
                },
            ),
            (
                "manual-slide-forward",
                EngineCommand::SetManualTransitionPosition {
                    position: EngineManualTransitionPosition::new(8_000).unwrap(),
                },
            ),
        ] {
            engine
                .execute(
                    CommandEnvelope::new(key, IdempotencyKey::new(key), command),
                    0,
                )
                .unwrap();
            let _ = engine.tick().unwrap();
        }
        engine
            .execute(
                CommandEnvelope::new(
                    "manual-slide-reverse",
                    IdempotencyKey::new("manual-slide-reverse"),
                    EngineCommand::SetManualTransitionPosition {
                        position: EngineManualTransitionPosition::new(2_500).unwrap(),
                    },
                ),
                0,
            )
            .unwrap();
        let frame = engine.tick().unwrap().program;

        assert_eq!(
            native_audio_mix_plan(frame).unwrap(),
            NativeAudioMixPlan {
                primary: old,
                primary_gain: SourceGain::new(2_000, 7_500, 10_000).unwrap(),
                secondary: Some((new, SourceGain::new(8_000, 2_500, 10_000).unwrap())),
            }
        );
        assert_eq!(
            native_mix_plan(frame).unwrap().transition.kind(),
            TransitionKind::Slide
        );
    }

    #[test]
    fn identical_fade_sources_render_once_at_unity_without_poisoning_runtime() {
        let source = input(1);
        let mut master = audio_test_master(&[(source, 0.25)], 2);

        assert!(master.service_next_frame().unwrap());
        let output = master
            .render_frame_audio(&frame_result_with_interval(
                0,
                source,
                Some(source),
                u32::MAX,
                0,
                u32::MAX,
                u32::MAX,
            ))
            .unwrap();
        for sample in output.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.25);
        }
        assert_eq!(master.expected_next_frame(), 1);

        assert!(master.service_next_frame().unwrap());
        master
            .render_frame_audio(&frame_result_with_mix(1, source, None, 0, 1))
            .unwrap();
        assert_eq!(master.expected_next_frame(), 2);
    }

    #[test]
    fn t_bar_master_audio_holds_reverses_and_accepts_irregular_ratios() {
        let old = input(1);
        let new = input(2);
        let mut master = audio_test_master(&[(old, 1.0), (new, -1.0)], 3);

        assert!(master.service_next_frame().unwrap());
        let held = master
            .render_frame_audio(&frame_result_with_interval(
                0,
                old,
                Some(new),
                7_500,
                10_000,
                7_500,
                7_500,
            ))
            .unwrap();
        for sample in held.plane(0).unwrap() {
            assert_sample_exact(*sample, -0.5);
        }

        assert!(master.service_next_frame().unwrap());
        let reversed = master
            .render_frame_audio(&frame_result_with_interval(
                1,
                old,
                Some(new),
                2_500,
                10_000,
                7_500,
                2_500,
            ))
            .unwrap();
        let reversed = reversed.plane(0).unwrap();
        assert!((reversed[0] - (-0.5 + 1.0 / 1_920.0)).abs() < 1.0e-6);
        assert_sample_exact(reversed[1_919], 0.5);

        assert!(master.service_next_frame().unwrap());
        let irregular = master
            .render_frame_audio(&frame_result_with_interval(
                2,
                old,
                Some(new),
                7_333,
                10_000,
                2_500,
                7_333,
            ))
            .unwrap();
        assert!((irregular.plane(0).unwrap()[1_919] - -0.4666).abs() < 1.0e-6);
    }

    #[test]
    fn linear_transition_master_audio_is_continuous_and_reaches_cut_endpoint() {
        let old = input(1);
        let new = input(2);
        for kind in [
            SwitcherTransitionKind::Fade,
            SwitcherTransitionKind::Wipe,
            SwitcherTransitionKind::AlphaFade,
        ] {
            let mut master = audio_test_master(&[(old, 1.0), (new, -1.0)], 3);
            let frame = |frame, primary, secondary, start, end, denominator| {
                frame_result_with_transition_interval(
                    frame,
                    primary,
                    secondary,
                    secondary.map(|_| kind),
                    start,
                    denominator,
                    start,
                    end,
                )
            };

            assert!(master.service_next_frame().unwrap());
            let first = master
                .render_frame_audio(&frame(0, old, Some(new), 0, 1, 2))
                .unwrap();
            assert!(master.service_next_frame().unwrap());
            let second = master
                .render_frame_audio(&frame(1, old, Some(new), 1, 2, 2))
                .unwrap();
            assert!(master.service_next_frame().unwrap());
            let cut = master
                .render_frame_audio(&frame(2, new, None, 0, 0, 1))
                .unwrap();

            let first = first.plane(0).unwrap();
            let second = second.plane(0).unwrap();
            let cut = cut.plane(0).unwrap();
            let step = 1.0 / 1_920.0;
            assert!((first[0] - (1.0 - step)).abs() < 1.0e-6);
            assert_sample_exact(first[1_919], 0.0);
            assert!((second[0] + step).abs() < 1.0e-6);
            assert_sample_exact(second[1_919], -1.0);
            assert_sample_exact(cut[0], -1.0);
            assert_sample_exact(cut[1_919], -1.0);
            assert!((second[0] - first[1_919] + step).abs() < 1.0e-6);
        }
    }

    #[test]
    fn fade_master_audio_uses_exact_fractional_cadence_intervals() {
        let old = input(1);
        let new = input(2);
        let mut master = audio_test_master(&[(old, 1.0), (new, -1.0)], 3);
        master.frame_rate = FrameRate::new(30_000, 1_001).unwrap();

        assert!(master.service_next_frame().unwrap());
        let first = master
            .render_frame_audio(&frame_result_with_mix(0, old, Some(new), 0, 2))
            .unwrap();
        assert!(master.service_next_frame().unwrap());
        let second = master
            .render_frame_audio(&frame_result_with_mix(1, old, Some(new), 1, 2))
            .unwrap();
        assert!(master.service_next_frame().unwrap());
        let cut = master
            .render_frame_audio(&frame_result_with_mix(2, new, None, 0, 1))
            .unwrap();

        assert_eq!(first.sample_count(), 1_601);
        assert_eq!(second.sample_count(), 1_602);
        assert_eq!(cut.sample_count(), 1_601);
        assert!((first.plane(0).unwrap()[0] - (1.0 - 1.0 / 1_601.0)).abs() < 1.0e-6);
        assert_sample_exact(first.plane(0).unwrap()[1_600], 0.0);
        assert!((second.plane(0).unwrap()[0] + 1.0 / 1_602.0).abs() < 1.0e-6);
        assert_sample_exact(second.plane(0).unwrap()[1_601], -1.0);
        assert_sample_exact(cut.plane(0).unwrap()[0], -1.0);
    }

    #[test]
    fn fake_audio_sink_is_bounded_and_reports_drop_oldest_telemetry() {
        let source_id = input(1);
        let mut master = silent_test_master(source_id, 1);
        assert!(master.service_next_frame().unwrap());
        master
            .render_frame(&frame_result(0, source_id, None))
            .unwrap();
        assert!(master.service_next_frame().unwrap());
        master
            .render_frame(&frame_result(1, source_id, None))
            .unwrap();

        assert_eq!(master.sink_len(), 1);
        let telemetry = master.sink_telemetry();
        assert_eq!(telemetry.received(), 2);
        assert_eq!(telemetry.accepted(), 2);
        assert_eq!(telemetry.dropped_oldest(), 1);
        assert_eq!(telemetry.high_watermark(), 1);
        let only = master.collected_audio().next().unwrap();
        assert_eq!(only.timing().sequence().get(), 1);
    }

    #[test]
    fn returned_master_audio_exactly_matches_sink_sequence_and_sample_span() {
        let source_id = input(1);
        let mut master = silent_test_master(source_id, 1);
        master.expected_next_frame = 123;

        assert!(master.service_next_frame().unwrap());
        let returned = master
            .render_frame_audio(&frame_result(123, source_id, None))
            .unwrap();

        assert_eq!(master.collected_audio().next(), Some(&returned));
        assert_eq!(returned.timing().sequence().get(), 123);
        assert_eq!(returned.sample_count(), 1_920);
        assert_eq!(master.expected_next_frame(), 124);
    }

    #[test]
    fn returned_master_audio_sink_failure_is_sticky_and_transactional() {
        let source_id = input(1);
        let secondary = input(2);
        let mut master = audio_test_master(&[(source_id, 1.0), (secondary, -1.0)], 1);
        master.sink = CollectingAudioSink::new(1, OverflowPolicy::Reject).unwrap();
        master
            .mixer
            .set_input_state(
                source_id,
                InputState {
                    gain: fm_audio::Gain::SILENCE,
                    follow_video: true,
                    ..InputState::default()
                },
                3_840,
            )
            .unwrap();

        assert!(master.service_next_frame().unwrap());
        let first = master
            .render_frame_audio(&frame_result_with_mix(0, source_id, Some(secondary), 0, 2))
            .unwrap();
        let gain_after_first = master.mixer.current_linear_gain(source_id);
        assert!((gain_after_first.unwrap() - 0.5).abs() < 1.0e-5);
        assert!(master.service_next_frame().unwrap());
        let ready = master.ready_frame;
        let source_before = master.sources[&source_id]
            .synchronizer
            .as_ref()
            .unwrap()
            .telemetry();
        let secondary_before = master.sources[&secondary]
            .synchronizer
            .as_ref()
            .unwrap()
            .telemetry();

        assert!(matches!(
            master.render_frame_audio(&frame_result_with_mix(1, source_id, Some(secondary), 1, 2,)),
            Err(NativeMasterError::SinkRejected)
        ));
        assert_eq!(master.expected_next_frame(), 1);
        assert_eq!(master.ready_frame, ready);
        assert_eq!(master.collected_audio().next(), Some(&first));
        assert_eq!(
            master.sources[&source_id]
                .synchronizer
                .as_ref()
                .unwrap()
                .telemetry(),
            source_before
        );
        assert_eq!(
            master.sources[&secondary]
                .synchronizer
                .as_ref()
                .unwrap()
                .telemetry(),
            secondary_before
        );
        assert_eq!(
            master.mixer.current_linear_gain(source_id),
            gain_after_first
        );
        assert!(matches!(
            master.render_frame_audio(&frame_result_with_mix(1, source_id, Some(secondary), 1, 2,)),
            Err(NativeMasterError::Failed)
        ));
        assert_eq!(master.expected_next_frame(), 1);
        assert_eq!(master.ready_frame, ready);
        assert_eq!(master.collected_audio().next(), Some(&first));
        assert_eq!(
            master.mixer.current_linear_gain(source_id),
            gain_after_first
        );
    }

    #[test]
    fn restored_master_cursor_services_absolute_frame_without_allocator_replay() {
        let source_id = input(1);
        let mut master = silent_test_master(source_id, 1);
        master.expected_next_frame = 123;

        assert!(master.service_next_frame().unwrap());
        master
            .render_frame(&frame_result(123, source_id, None))
            .unwrap();

        assert_eq!(master.expected_next_frame(), 124);
        let output = master.collected_audio().next().unwrap();
        assert_eq!(output.timing().sequence().get(), 123);
        assert_eq!(
            output.timing().original_timestamp().timestamp().ticks(),
            236_160
        );
        assert_eq!(output.sample_count(), 1_920);
    }

    #[test]
    fn decoder_and_worker_messages_are_send() {
        fn assert_send<T: Send>() {}

        assert_send::<LocalVideoDecoder>();
        assert_send::<LocalAudioDecoder>();
        assert_send::<NativeDecodeRequest>();
        assert_send::<NativeDecodeResult>();
        assert_send::<NativeAudioDecodeRequest>();
        assert_send::<NativeAudioDecodeResult>();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a native macOS Metal adapter"]
    fn native_metal_program_readback_is_tightly_packed_and_reusable() {
        let runtime = NativeMediaRuntime::new_blocking([NativeBackend::Metal]).unwrap();
        let mut owner = runtime
            .create_program_readback_blocking(
                NonZeroU32::new(3).unwrap(),
                NonZeroU32::new(2).unwrap(),
            )
            .unwrap();
        assert_eq!((owner.width(), owner.height()), (3, 2));

        let source = retained_frame(ClockDomainId::new(NonZeroU128::new(7).unwrap()), 0, 0)
            .with_metadata(VideoFrameMetadata::new(
                ColorMetadata {
                    primaries: ColorPrimaries::Bt709,
                    transfer: TransferFunction::Srgb,
                    matrix: MatrixCoefficients::Identity,
                    range: SignalRange::Full,
                    chroma_location: ChromaLocation::Center,
                },
                Some(AlphaMode::Straight),
            ))
            .unwrap();
        let working = block_on(runtime.normalizer.normalize(runtime.context(), &source)).unwrap();
        let first = runtime
            .readback_program_blocking(&mut owner, working.texture())
            .unwrap();
        let second = runtime
            .readback_program_blocking(&mut owner, working.texture())
            .unwrap();

        assert_eq!((first.width, first.height, first.stride), (3, 2, 12));
        assert_eq!(first.rgba.len(), 24);
        assert!(
            first
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [0, 0, 0, 255])
        );
        assert_eq!(second, first);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a native macOS Metal adapter"]
    fn native_metal_realizes_per_output_overlay_variants_simultaneously() {
        let runtime = NativeMediaRuntime::new_blocking([NativeBackend::Metal]).unwrap();
        let clock_domain = ClockDomainId::new(NonZeroU128::new(76).unwrap());
        let program = input(1);
        let preview = input(2);
        let overlay = input(3);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [
                    NativeResolvedSource::RetainedFrame {
                        input: program,
                        frame: colored_retained_frame(clock_domain, [255, 0, 0, 255]),
                    },
                    NativeResolvedSource::RetainedFrame {
                        input: preview,
                        frame: colored_retained_frame(clock_domain, [255, 0, 0, 255]),
                    },
                    NativeResolvedSource::RetainedFrame {
                        input: overlay,
                        frame: colored_retained_frame(clock_domain, [0, 0, 255, 255]),
                    },
                ],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let clean = output(10);
        let dirty = output(11);
        let mut project = native_plan_project(1, 1);
        for source in [program, preview, overlay] {
            add_leaf(&mut project, source);
        }
        add_output(&mut project, clean);
        add_output(&mut project, dirty);
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let channel = fm_switcher::OverlayChannelId::new(1).unwrap();
        let mut switcher =
            SwitcherState::new(vec![program, preview, overlay], program, preview).unwrap();
        switcher.take_overlay(channel, overlay).unwrap();
        let _ = switcher.set_overlay_output_inclusion(channel, dirty, true);
        let mut frame = frame_result(0, program, None);
        frame.overlays = switcher.overlays().clone();

        let outputs = runtime
            .render_project_outputs_with_stingers_blocking(
                playback.registry(),
                playback.registry(),
                &project,
                &frame,
            )
            .unwrap();

        assert_eq!(
            outputs
                .iter()
                .map(NativeOutputFrame::output)
                .collect::<Vec<_>>(),
            vec![clean, dirty]
        );
        let clean = rgba16f_components(
            &block_on(runtime.diagnostic_readback(outputs[0].texture()))
                .unwrap()
                .bytes,
        );
        let dirty = rgba16f_components(
            &block_on(runtime.diagnostic_readback(outputs[1].texture()))
                .unwrap()
                .bytes,
        );
        assert!(clean[0] > clean[2], "clean output remains Program red");
        assert!(dirty[2] > dirty[0], "dirty output receives overlay blue");
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a native macOS Metal adapter"]
    fn native_metal_project_stinger_changes_base_at_the_configured_cut() {
        let runtime = NativeMediaRuntime::new_blocking([NativeBackend::Metal]).unwrap();
        let clock_domain = ClockDomainId::new(NonZeroU128::new(77).unwrap());
        let program = input(1);
        let preview = input(2);
        let media = input(3);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [
                    NativeResolvedSource::RetainedFrame {
                        input: program,
                        frame: colored_retained_frame(clock_domain, [255, 0, 0, 255]),
                    },
                    NativeResolvedSource::RetainedFrame {
                        input: preview,
                        frame: colored_retained_frame(clock_domain, [0, 0, 255, 255]),
                    },
                    NativeResolvedSource::RetainedFrame {
                        input: media,
                        frame: colored_retained_frame(clock_domain, [0, 255, 0, 128]),
                    },
                ],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(1, 1);
        for source in [program, preview, media] {
            add_leaf(&mut project, source);
        }
        project.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(1).unwrap(),
            media,
            true,
            1,
            fm_model::StingerAudioPolicy::Muted,
            fm_model::StingerMissingMediaFallback::Cut,
        ));
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let slot = fm_switcher::StingerSlotId::new(1).unwrap();
        let render = |frame_index| {
            let frame = frame_result_with_transition_interval(
                0,
                program,
                Some(preview),
                Some(SwitcherTransitionKind::Stinger(slot)),
                frame_index,
                2,
                frame_index,
                frame_index + 1,
            );
            let output = runtime
                .render_project_frame_result_blocking(playback.registry(), &project, &frame)
                .unwrap();
            block_on(runtime.diagnostic_readback(&output)).unwrap()
        };
        let before = rgba16f_components(&render(0).bytes);
        let at_cut = rgba16f_components(&render(1).bytes);
        assert!(
            before[0] > before[2],
            "Program red must be the initial base"
        );
        assert!(at_cut[2] > at_cut[0], "Preview blue must be the cut base");
        assert!(before[1] > 0.0 && at_cut[1] > 0.0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a native macOS Metal adapter"]
    fn native_metal_project_applies_input_and_program_grades() {
        let runtime = NativeMediaRuntime::new_blocking([NativeBackend::Metal]).unwrap();
        let clock_domain = ClockDomainId::new(NonZeroU128::new(79).unwrap());
        let program = input(1);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::RetainedFrame {
                    input: program,
                    frame: colored_retained_frame(clock_domain, [255, 0, 0, 255]),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(1, 1);
        add_leaf(&mut project, program);
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let frame = frame_result(0, program, None);
        let render = |plan: &NativeProjectPlan| {
            let output = runtime
                .render_project_frame_result_blocking(playback.registry(), plan, &frame)
                .unwrap();
            rgba16f_components(
                &block_on(runtime.diagnostic_readback(&output))
                    .unwrap()
                    .bytes,
            )
        };
        let ungraded = render(&plan);
        assert!(ungraded[0] > 0.5 && ungraded[1] < 0.05, "ungraded red");

        // A monochrome input grade turns the red input grey.
        let monochrome = fm_grade::Grade {
            saturation_permille: 0,
            ..fm_grade::Grade::IDENTITY
        };
        let mut grading = fm_model::ProjectGrading::default();
        grading
            .set_input(
                program,
                Some(fm_model::GradeSource::Inline(Box::new(monochrome))),
            )
            .unwrap();
        let compiled =
            fm_engine::CompiledProjectGrades::compile_grading(&grading, &BTreeMap::new()).unwrap();
        plan.set_grades(
            runtime
                .prepare_project_grades_blocking(1, &compiled)
                .unwrap(),
        );
        let input_graded = render(&plan);
        assert!(
            (input_graded[0] - input_graded[1]).abs() < 0.02,
            "grey input"
        );

        // A darker program grade then lowers the composed output.
        let darker = fm_grade::Grade {
            exposure_millistops: -2000,
            ..fm_grade::Grade::IDENTITY
        };
        grading
            .set_program(Some(fm_model::GradeSource::Inline(Box::new(darker))))
            .unwrap();
        let compiled =
            fm_engine::CompiledProjectGrades::compile_grading(&grading, &BTreeMap::new()).unwrap();
        plan.set_grades(
            runtime
                .prepare_project_grades_blocking(2, &compiled)
                .unwrap(),
        );
        let program_graded = render(&plan);
        assert!(program_graded[1] < input_graded[1] * 0.75, "darker program");
        assert!((program_graded[3] - 1.0).abs() < 1.0e-3, "alpha kept");
    }

    /// SW-019: a Scene input's grade colours the composed scene it shows on
    /// Program. Skips where no native adapter exists unless
    /// `FM_REQUIRE_NATIVE_MEDIA=1`.
    #[test]
    fn native_project_grades_a_scene_input_over_its_composed_scene() {
        #[cfg(target_os = "macos")]
        const BACKEND: NativeBackend = NativeBackend::Metal;
        #[cfg(target_os = "windows")]
        const BACKEND: NativeBackend = NativeBackend::Dx12;
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        const BACKEND: NativeBackend = NativeBackend::Vulkan;
        let runtime = match NativeMediaRuntime::new_blocking([BACKEND]) {
            Ok(runtime) => runtime,
            Err(error) => {
                assert!(
                    std::env::var("FM_REQUIRE_NATIVE_MEDIA").as_deref() != Ok("1"),
                    "FM_REQUIRE_NATIVE_MEDIA=1: {error}"
                );
                eprintln!("skipping: no native adapter ({error})");
                return;
            }
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(80).unwrap());
        let leaf = input(1);
        let shown = input(2);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [NativeResolvedSource::RetainedFrame {
                    input: leaf,
                    frame: colored_retained_frame(clock_domain, [255, 0, 0, 255]),
                }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, leaf);
        add_scene_input(&mut project, shown, scene(10), None);
        add_scene(
            &mut project,
            scene(10),
            vec![layer(SourceRef::Input(leaf), 0)],
        );
        let mut plan =
            NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let frame = frame_result(0, shown, None);
        let render = |plan: &NativeProjectPlan| {
            let output = runtime
                .render_project_frame_result_blocking(playback.registry(), plan, &frame)
                .unwrap();
            rgba16f_components(
                &block_on(runtime.diagnostic_readback(&output))
                    .unwrap()
                    .bytes,
            )
        };
        let ungraded = render(&plan);
        assert!(
            ungraded[0] > 0.5 && ungraded[0] > ungraded[1] * 4.0,
            "ungraded red {ungraded:?}"
        );
        let mut grading = fm_model::ProjectGrading::default();
        grading
            .set_input(
                shown,
                Some(fm_model::GradeSource::Inline(Box::new(fm_grade::Grade {
                    saturation_permille: 0,
                    ..fm_grade::Grade::IDENTITY
                }))),
            )
            .unwrap();
        let compiled =
            fm_engine::CompiledProjectGrades::compile_grading(&grading, &BTreeMap::new()).unwrap();
        plan.set_grades(
            runtime
                .prepare_project_grades_blocking(1, &compiled)
                .unwrap(),
        );
        let graded = render(&plan);
        assert!(
            (graded[0] - graded[1]).abs() < 0.02 && (graded[1] - graded[2]).abs() < 0.02,
            "grey scene {graded:?}"
        );
    }

    /// SW-005: an overlay motion transition moves the layer over Program at
    /// the switcher's exact progress, entering from transparency and leaving
    /// to it, and settles to the plain overlay. Skips where no native
    /// adapter exists unless `FM_REQUIRE_NATIVE_MEDIA=1`.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn native_project_overlay_motion_wipes_the_layer_in_and_out_over_program() {
        #[cfg(target_os = "macos")]
        const BACKEND: NativeBackend = NativeBackend::Metal;
        #[cfg(target_os = "windows")]
        const BACKEND: NativeBackend = NativeBackend::Dx12;
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        const BACKEND: NativeBackend = NativeBackend::Vulkan;
        let runtime = match NativeMediaRuntime::new_blocking([BACKEND]) {
            Ok(runtime) => runtime,
            Err(error) => {
                assert!(
                    std::env::var("FM_REQUIRE_NATIVE_MEDIA").as_deref() != Ok("1"),
                    "FM_REQUIRE_NATIVE_MEDIA=1: {error}"
                );
                eprintln!("skipping: no native adapter ({error})");
                return;
            }
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(81).unwrap());
        let program = input(1);
        let preview = input(2);
        let overlay = input(3);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [
                    NativeResolvedSource::RetainedFrame {
                        input: program,
                        frame: colored_retained_frame(clock_domain, [255, 0, 0, 255]),
                    },
                    NativeResolvedSource::RetainedFrame {
                        input: preview,
                        frame: colored_retained_frame(clock_domain, [0, 255, 0, 255]),
                    },
                    NativeResolvedSource::RetainedFrame {
                        input: overlay,
                        frame: colored_retained_frame(clock_domain, [0, 0, 255, 255]),
                    },
                ],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let shown = output(10);
        let mut project = native_plan_project(8, 2);
        for source in [program, preview, overlay] {
            add_leaf(&mut project, source);
        }
        add_output(&mut project, shown);
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let channel = fm_switcher::OverlayChannelId::new(1).unwrap();
        let mut switcher =
            SwitcherState::new(vec![program, preview, overlay], program, preview).unwrap();
        let _ = switcher
            .configure_overlay_transition(channel, fm_switcher::OverlayTransitionKind::Wipe, 4)
            .unwrap();
        let _ = switcher.set_overlay_output_inclusion(channel, shown, true);
        // Blue columns of the composed output's first row: red is Program,
        // blue the overlay.
        let blue_columns = |switcher: &SwitcherState| {
            let mut frame = frame_result(0, program, None);
            frame.overlays = switcher.overlays().clone();
            let outputs = runtime
                .render_project_outputs_with_stingers_blocking(
                    playback.registry(),
                    playback.registry(),
                    &project,
                    &frame,
                )
                .unwrap();
            let readback = block_on(runtime.diagnostic_readback(outputs[0].texture())).unwrap();
            (0..8)
                .map(|x| {
                    let pixel = rgba16f_components(&readback.bytes[x * 8..]);
                    assert!((pixel[3] - 1.0).abs() < 1.0e-3, "opaque output {pixel:?}");
                    if pixel[2] > 0.5 && pixel[0] < 0.5 {
                        'B'
                    } else {
                        assert!(pixel[0] > 0.5 && pixel[2] < 0.5, "red or blue {pixel:?}");
                        'R'
                    }
                })
                .collect::<String>()
        };
        let _ = switcher.request_overlay_take(channel, overlay).unwrap();
        let motion = switcher.overlay(channel).motion().unwrap();
        assert!(motion.entering);
        assert_eq!((motion.numerator, motion.denominator), (0, 4));
        assert_eq!(blue_columns(&switcher), "RRRRRRRR");
        let _ = switcher.advance_frame_events();
        assert_eq!(blue_columns(&switcher), "BBRRRRRR");
        let _ = switcher.advance_frame_events();
        assert_eq!(blue_columns(&switcher), "BBBBRRRR");
        let _ = switcher.advance_frame_events();
        let _ = switcher.advance_frame_events();
        assert_eq!(switcher.overlay(channel).motion(), None);
        assert_eq!(blue_columns(&switcher), "BBBBBBBB");
        // Leaving wipes Program back in from the left.
        let _ = switcher.request_overlay_off(channel);
        let _ = switcher.advance_frame_events();
        let motion = switcher.overlay(channel).motion().unwrap();
        assert!(!motion.entering);
        assert_eq!(blue_columns(&switcher), "RRBBBBBB");
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires FFmpeg, ffprobe, and a native macOS Metal adapter"]
    #[allow(clippy::too_many_lines)]
    fn native_metal_local_stinger_pages_restarts_and_preserves_normal_playback() {
        let directory = tempfile::tempdir().unwrap();
        let path = create_local_stinger_fixture(directory.path());
        let adapter = Adapter::new(fm_codec_ffmpeg::Config {
            allowed_root: Some(directory.path().to_owned()),
            ..fm_codec_ffmpeg::Config::default()
        })
        .unwrap();
        let runtime = NativeMediaRuntime::new_blocking([NativeBackend::Metal]).unwrap();
        let clock_domain = ClockDomainId::new(NonZeroU128::new(78).unwrap());
        let program = input(1);
        let preview = input(2);
        let media = input(3);
        let playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                Some(&adapter),
                [
                    NativeResolvedSource::RetainedFrame {
                        input: program,
                        frame: solid_retained_frame(clock_domain, [255, 0, 0, 255], 2, 2),
                    },
                    NativeResolvedSource::RetainedFrame {
                        input: preview,
                        frame: solid_retained_frame(clock_domain, [0, 0, 255, 255], 2, 2),
                    },
                    NativeResolvedSource::LocalVideo {
                        input: media,
                        path: path.clone(),
                    },
                ],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let mut stingers = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                Some(&adapter),
                [NativeResolvedSource::LocalVideo { input: media, path }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        stingers.enable_stinger_source(media).unwrap();
        assert_eq!(playback.registry.sources[&media].frames.len(), 8);
        assert_eq!(stingers.registry.sources[&media].frames.len(), 8);
        assert!(!stingers.registry.sources[&media].end_of_stream);
        let normal_offsets = playback.registry.sources[&media].offsets_ns.clone();

        let mut project = native_plan_project(2, 2);
        for source in [program, preview, media] {
            add_leaf(&mut project, source);
        }
        project.add_stinger(StingerConfig::new(
            StingerSlotNumber::new(1).unwrap(),
            media,
            true,
            6,
            fm_model::StingerAudioPolicy::Muted,
            fm_model::StingerMissingMediaFallback::Cut,
        ));
        let project = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let slot = fm_switcher::StingerSlotId::new(1).unwrap();
        let render = |frame_index, stingers: &NativeSourcePlayback| {
            let frame = frame_result_with_transition_interval(
                0,
                program,
                Some(preview),
                Some(SwitcherTransitionKind::Stinger(slot)),
                frame_index,
                12,
                frame_index,
                frame_index + 1,
            );
            runtime
                .render_project_frame_result_with_stingers_blocking(
                    playback.registry(),
                    stingers.registry(),
                    &project,
                    &frame,
                )
                .map(|output| block_on(runtime.diagnostic_readback(&output)).unwrap())
                .unwrap()
        };
        let mut rendered = Vec::new();
        for frame_index in 0..12 {
            let deadline =
                stinger_frame_deadline(FrameRate::new(30, 1).unwrap(), frame_index).unwrap();
            for _ in 0..10_000 {
                if runtime
                    .service_source_playback_for_input_blocking(&mut stingers, media, deadline)
                    .unwrap()
                {
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(
                stingers.registry.sources[&media].covers_deadline(deadline),
                "Stinger ring did not cover clip frame {frame_index}: offsets={:?}, eos={}, in_flight={:?}",
                stingers.registry.sources[&media].offsets_ns,
                stingers.registry.sources[&media].end_of_stream,
                stingers.registry.sources[&media].in_flight,
            );
            rendered.push(render(frame_index, &stingers));
        }
        assert!(stingers.registry.sources[&media].frames.len() <= 8);
        assert_eq!(playback.registry.sources[&media].offsets_ns, normal_offsets);

        let restart_deadline = stinger_frame_deadline(FrameRate::new(30, 1).unwrap(), 0).unwrap();
        for _ in 0..10_000 {
            if runtime
                .service_source_playback_for_input_blocking(&mut stingers, media, restart_deadline)
                .unwrap()
            {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(1));
        }
        let restarted = render(0, &stingers);
        let first = &rendered[0];
        let middle = &rendered[5];
        let last = &rendered[11];
        let first_components = rgba16f_components(&first.bytes);
        let middle_components = rgba16f_components(&middle.bytes);
        let last_components = rgba16f_components(&last.bytes);
        assert!(first_components[0] > first_components[2]);
        assert!(middle_components[1] > 0.0 && middle_components[2] > 0.0);
        assert!(last_components[0] > last_components[2] && last_components[1] > last_components[2]);
        assert_eq!(restarted.bytes, first.bytes);
    }

    fn output_plan(
        slot: u8,
        output: u128,
        audio: fm_switcher::AudioSource,
    ) -> fm_switcher::OutputRenderPlan {
        fm_switcher::OutputRenderPlan {
            slot: fm_switcher::LogicalOutputSlot::new(slot).unwrap(),
            output: OutputId::new(NonZeroU128::new(output).unwrap()),
            video: fm_switcher::OutputVideo::Background(fm_switcher::BackgroundPlan {
                primary: fm_switcher::FeedLayer::Input(input(1)),
                secondary: None,
                transition_kind: None,
                mix_numerator: 0,
                mix_denominator: 1,
                fade_to_black: fm_switcher::FadeToBlackPosition::LIVE,
            }),
            overlays: Vec::new(),
            audio,
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // crossfade, silence, and nested delay in one render
    fn logical_output_audio_renders_mix_routes_with_crossfades_and_delay() {
        let program = input(1);
        let a = input(2);
        let b = input(3);
        let mut master = audio_test_master(&[(program, 0.1), (a, 0.2), (b, 0.4)], 3);
        let mix_two = fm_switcher::MixId::new(2).unwrap();
        let mix_three = fm_switcher::MixId::new(3).unwrap();
        let route = fm_switcher::MixAudio {
            primary: fm_switcher::MixAudioSource::Input(a),
            secondary: Some(fm_switcher::MixAudioSource::Input(b)),
            numerator: 1,
            denominator: 2,
        };
        let mix =
            |number: fm_switcher::MixId, audio: fm_switcher::MixAudio| fm_switcher::MixFrame {
                mix: number,
                primary: fm_switcher::MixLayer::Input(a),
                secondary: None,
                transition_kind: None,
                mix_numerator: 0,
                mix_denominator: 1,
                mix_start_numerator: 0,
                mix_end_numerator: 0,
                preview: None,
                overlays: [None; fm_switcher::OVERLAY_CHANNEL_COUNT],
                fade_to_black: fm_switcher::FadeToBlackFrame::LIVE,
                audio,
            };
        let mut first = frame_result(0, program, None);
        first.secondary_mixes = fm_switcher::MixBankFrame {
            frame: 0,
            mixes: vec![
                mix(mix_two, route),
                mix(
                    mix_three,
                    fm_switcher::MixAudio {
                        primary: fm_switcher::MixAudioSource::Input(b),
                        secondary: None,
                        numerator: 0,
                        denominator: 1,
                    },
                ),
            ],
        };
        first.logical_outputs = fm_switcher::OutputRoutingFrame {
            outputs: std::array::from_fn(|index| match index {
                0 => Some(Ok(output_plan(1, 7, fm_switcher::AudioSource::Mix(route)))),
                1 => Some(Ok(output_plan(2, 8, fm_switcher::AudioSource::Silent))),
                _ => None,
            }),
            render_order: Vec::new(),
        };

        assert!(master.service_next_frame().unwrap());
        master.render_frame_audio(&first).unwrap();
        let outputs = master.take_logical_output_audio();
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0].0, OutputId::new(NonZeroU128::new(7).unwrap()));
        for sample in outputs[0].1.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.3);
        }
        assert_eq!(outputs[1].0, OutputId::new(NonZeroU128::new(8).unwrap()));
        assert!(
            outputs[1]
                .1
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| *sample == 0.0)
        );

        let mut second = frame_result(1, program, None);
        second.secondary_mixes = fm_switcher::MixBankFrame {
            frame: 1,
            mixes: vec![mix(
                mix_two,
                fm_switcher::MixAudio {
                    primary: fm_switcher::MixAudioSource::Mix {
                        mix: mix_three,
                        frame: 0,
                    },
                    secondary: None,
                    numerator: 0,
                    denominator: 1,
                },
            )],
        };
        second.logical_outputs = fm_switcher::OutputRoutingFrame {
            outputs: std::array::from_fn(|index| {
                (index == 0).then(|| {
                    Ok(output_plan(
                        1,
                        7,
                        fm_switcher::AudioSource::Mix(fm_switcher::MixAudio {
                            primary: fm_switcher::MixAudioSource::Mix {
                                mix: mix_three,
                                frame: 0,
                            },
                            secondary: None,
                            numerator: 0,
                            denominator: 1,
                        }),
                    ))
                })
            }),
            render_order: Vec::new(),
        };
        assert!(master.service_next_frame().unwrap());
        master.render_frame_audio(&second).unwrap();
        let outputs = master.take_logical_output_audio();
        assert_eq!(outputs.len(), 1);
        for sample in outputs[0].1.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.4);
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn logical_output_bus_maps_resolve_the_legacy_project_bus_graph() {
        use fm_model::{AudioBus, BusSend, Output, StartupPolicy};

        let program = input(1);
        let bus = |value: u128| BusId::new(NonZeroU128::new(value).unwrap());
        let root = bus(10);
        let mid = bus(11);
        let leaf = bus(12);
        let output = |value: u128| OutputId::new(NonZeroU128::new(value).unwrap());
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, program);
        for (id, name, destinations) in [
            (root, "Root", vec![mid, leaf]),
            (mid, "Mid", vec![leaf]),
            (leaf, "Leaf", Vec::new()),
        ] {
            project.add_audio_bus(AudioBus {
                id,
                name: name.into(),
                sends: destinations
                    .into_iter()
                    .map(|destination| BusSend { destination })
                    .collect(),
            });
        }
        for (id, audio_source) in [(7, root), (8, leaf), (9, bus(99))] {
            project.add_output(Output {
                id: output(id),
                name: format!("Output {id}"),
                video_source: scene(99),
                audio_source,
                startup: StartupPolicy::Stopped,
                required_capabilities: Vec::new(),
            });
        }
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        assert_eq!(plan.audio_bus_gain(root), 1);
        assert_eq!(plan.audio_bus_gain(mid), 1);
        assert_eq!(plan.audio_bus_gain(leaf), 2);
        assert_eq!(plan.audio_bus_gain(bus(99)), 0);
        assert_eq!(plan.output_audio_gain(output(7)), Some(1));
        assert_eq!(plan.output_audio_gain(output(8)), Some(2));
        assert_eq!(plan.output_audio_gain(output(9)), None);

        let mut master = audio_test_master(&[(program, 0.25)], 2);
        master.realize_project_audio(&plan).unwrap();
        let mut frame = frame_result(0, program, None);
        frame.logical_outputs = fm_switcher::OutputRoutingFrame {
            outputs: std::array::from_fn(|index| match index {
                0 => Some(Ok(output_plan(1, 7, fm_switcher::AudioSource::Bus(root)))),
                1 => Some(Ok(output_plan(2, 8, fm_switcher::AudioSource::Bus(mid)))),
                2 => Some(Ok(output_plan(3, 9, fm_switcher::AudioSource::Bus(leaf)))),
                3 => Some(Ok(output_plan(
                    4,
                    10,
                    fm_switcher::AudioSource::Bus(bus(99)),
                ))),
                _ => None,
            }),
            render_order: Vec::new(),
        };
        assert!(master.service_next_frame().unwrap());
        master.render_project_frame_audio(&frame, &plan).unwrap();
        let outputs = master.take_logical_output_audio();
        assert_eq!(
            outputs
                .iter()
                .map(|(output, _)| *output)
                .collect::<Vec<_>>(),
            [
                OutputId::new(NonZeroU128::new(7).unwrap()),
                OutputId::new(NonZeroU128::new(8).unwrap()),
                OutputId::new(NonZeroU128::new(9).unwrap()),
                OutputId::new(NonZeroU128::new(10).unwrap()),
            ]
        );
        for sample in outputs[0].1.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.25);
        }
        for sample in outputs[1].1.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.25);
        }
        for sample in outputs[2].1.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.5);
        }
        assert!(
            outputs[3]
                .1
                .plane(0)
                .unwrap()
                .iter()
                .all(|sample| *sample == 0.0)
        );
        let overrides = master.take_override_audio();
        assert_eq!(
            overrides
                .iter()
                .map(|(output, _)| *output)
                .collect::<Vec<_>>(),
            [output(8)]
        );
        for sample in overrides[0].1.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.5);
        }
    }

    #[test]
    fn main_program_audio_follows_the_mix_bank_main_frame() {
        use fm_switcher::{
            FadeToBlackFrame, MixAudio, MixAudioSource, MixBankFrame, MixFrame, MixId, MixLayer,
            OVERLAY_CHANNEL_COUNT,
        };

        let first = input(1);
        let second = input(2);
        let mut project = native_plan_project(4, 2);
        add_leaf(&mut project, first);
        add_leaf(&mut project, second);
        let plan = NativeProjectPlan::compile(&project, NativeProjectLimits::default()).unwrap();
        let mut master = audio_test_master(&[(first, 0.25), (second, 0.75)], 1);
        master.realize_project_audio(&plan).unwrap();
        let mut frame = frame_result(0, first, None);
        frame.secondary_mixes = MixBankFrame {
            frame: 0,
            mixes: vec![MixFrame {
                mix: MixId::MAIN,
                primary: MixLayer::Input(second),
                secondary: None,
                transition_kind: None,
                mix_numerator: 0,
                mix_denominator: 1,
                mix_start_numerator: 0,
                mix_end_numerator: 0,
                preview: Some(MixLayer::Input(first)),
                overlays: [None; OVERLAY_CHANNEL_COUNT],
                fade_to_black: FadeToBlackFrame::LIVE,
                audio: MixAudio {
                    primary: MixAudioSource::Input(second),
                    secondary: None,
                    numerator: 0,
                    denominator: 1,
                },
            }],
        };
        assert!(master.service_next_frame().unwrap());
        let block = master.render_project_frame_audio(&frame, &plan).unwrap();
        for sample in block.plane(0).unwrap() {
            assert_sample_exact(*sample, 0.75);
        }
    }

    #[test]
    fn guide_overlay_has_opaque_yellow_outlines_and_clear_pixels() {
        let selection =
            SafeAreaGuideSelection::from_tokens("title,rect:2500:2500:5000:5000,outputs").unwrap();
        let bytes = guide_overlay_rgba16f(&selection, 64, 36).unwrap();
        assert_eq!(bytes.len(), 64 * 36 * 8);
        // Title safe on 64x36 is x=3, y=2, width=57, height=32.
        assert_eq!(
            rgba16f_pixel(&bytes, 64, 3, 2).map(f32::to_bits),
            [1.0_f32, 1.0, 0.0, 1.0].map(f32::to_bits),
            "title-safe outline is opaque yellow"
        );
        assert_eq!(
            rgba16f_pixel(&bytes, 64, 32, 18).map(f32::to_bits),
            [0.0_f32; 4].map(f32::to_bits),
            "interior stays clear"
        );
        // The custom rectangle is x=16, y=9, width=32, height=18.
        assert_eq!(
            rgba16f_pixel(&bytes, 64, 16, 9).map(f32::to_bits),
            [1.0_f32, 1.0, 0.0, 1.0].map(f32::to_bits)
        );
        assert_eq!(
            rgba16f_pixel(&bytes, 64, 0, 0).map(f32::to_bits),
            [0.0_f32; 4].map(f32::to_bits)
        );
    }

    #[test]
    fn routed_guides_composite_onto_full_screen_display_textures() {
        let Some(runtime) = native_test_runtime() else {
            return;
        };
        let width = 64_u32;
        let height = 36_u32;
        let mut blue = Vec::with_capacity(usize::try_from(width * height).unwrap() * 8);
        for _ in 0..width * height {
            for component in [0.0_f32, 0.0, 1.0, 1.0] {
                blue.extend_from_slice(&f16::from_f32(component).to_le_bytes());
            }
        }
        let base = block_on(runtime.context.upload_rgba16_float(
            width,
            height,
            usize::try_from(width).unwrap() * 8,
            &blue,
        ))
        .unwrap();

        runtime.set_safe_area_guides(SafeAreaGuideSelection {
            title: true,
            outputs: false,
            ..SafeAreaGuideSelection::NONE
        });
        assert!(
            runtime
                .route_safe_area_guides_texture_blocking(&base)
                .unwrap()
                .is_none(),
            "operator-only guides leave display textures unchanged"
        );
        runtime.set_safe_area_guides(SafeAreaGuideSelection::from_tokens("title,outputs").unwrap());
        let routed = runtime
            .route_safe_area_guides_texture_blocking(&base)
            .unwrap()
            .expect("routed guides produce a display texture");
        let mut owner = runtime
            .create_program_readback_blocking(
                NonZeroU32::new(width).unwrap(),
                NonZeroU32::new(height).unwrap(),
            )
            .unwrap();
        let readback = runtime
            .readback_program_blocking(&mut owner, &routed)
            .unwrap();
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let offset = usize::try_from((y * width + x) * 4).unwrap();
            readback.rgba[offset..offset + 4].try_into().unwrap()
        };
        assert_eq!(
            pixel(3, 2),
            [255, 255, 0, 255],
            "the title-safe outline burns yellow"
        );
        assert_eq!(
            pixel(32, 18),
            [0, 0, 255, 255],
            "the picture inside keeps its colour"
        );
        assert_eq!(pixel(0, 0), [0, 0, 255, 255]);

        // A routed selection that cannot be drawn is refused, never skipped.
        runtime.set_safe_area_guides(
            SafeAreaGuideSelection::from_tokens("rect:9999:0:1:10000,outputs").unwrap(),
        );
        assert!(matches!(
            runtime.route_safe_area_guides_texture_blocking(&base),
            Err(NativeMediaError::SafeArea(
                fm_compositor::SafeAreaError::CustomGuideEmpty { .. }
            ))
        ));
    }
}

/// The newest CPU frame every source of a playback holds (GX-011 exact
/// scene previews read it off the render loop).
#[cfg(test)]
mod latest_frame_tests {
    use std::num::NonZeroU128;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use fm_frame::{
        MediaTimestamp, NormalizedDuration, NormalizedTimestamp, OriginalTimestamp, SequenceNumber,
        TimeBase,
    };

    use super::*;

    #[cfg(target_os = "macos")]
    const BACKEND: NativeBackend = NativeBackend::Metal;
    #[cfg(target_os = "windows")]
    const BACKEND: NativeBackend = NativeBackend::Dx12;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    const BACKEND: NativeBackend = NativeBackend::Vulkan;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    /// A native runtime, or `None` (skipping) where no adapter exists
    /// unless `FM_REQUIRE_NATIVE_MEDIA=1`.
    fn runtime() -> Option<NativeMediaRuntime> {
        match NativeMediaRuntime::new_blocking([BACKEND]) {
            Ok(runtime) => Some(runtime),
            Err(error) => {
                assert!(
                    std::env::var("FM_REQUIRE_NATIVE_MEDIA").as_deref() != Ok("1"),
                    "FM_REQUIRE_NATIVE_MEDIA=1: {error}"
                );
                eprintln!("skipping: no native adapter ({error})");
                None
            }
        }
    }

    /// Whether `ffmpeg` runs; its absence fails under `FM_REQUIRE_FFMPEG=1`.
    fn ffmpeg_available() -> bool {
        let available = Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_ok_and(|output| output.status.success());
        assert!(
            available || std::env::var("FM_REQUIRE_FFMPEG").as_deref() != Ok("1"),
            "FM_REQUIRE_FFMPEG=1 but ffmpeg is unavailable"
        );
        available
    }

    /// A 2x2 sRGB BGRA FFV1 clip of `frames` frames at 30 fps, frame `n`
    /// filled with red `n`.
    fn clip(directory: &Path, frames: u8) -> PathBuf {
        let raw = directory.join("clip.rgba");
        let output = directory.join("clip.mkv");
        let mut bytes = Vec::new();
        for frame in 0..frames {
            for _ in 0..4 {
                bytes.extend_from_slice(&[frame, 0, 0, 255]);
            }
        }
        std::fs::write(&raw, bytes).unwrap();
        let status = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "rawvideo",
                "-pixel_format",
                "rgba",
                "-video_size",
                "2x2",
                "-framerate",
                "30",
                "-i",
            ])
            .arg(&raw)
            .args([
                "-frames:v",
                &frames.to_string(),
                "-vf",
                "setsar=1/1,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=full",
                "-c:v",
                "ffv1",
                "-pix_fmt",
                "bgra",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "iec61966-2-1",
                "-colorspace",
                "rgb",
                "-color_range",
                "pc",
            ])
            .arg(&output)
            .status()
            .unwrap();
        assert!(status.success());
        output
    }

    fn sequence(latest: &NativeLatestFrames, input: InputId) -> Option<u64> {
        latest
            .get(input)
            .map(|frame| frame.timing().sequence().get())
    }

    /// A decoded file keeps the last frame of each decoded window: after
    /// preflight the end of the initial ring, then each refill's newest
    /// frame, up to the last frame of the file. The pixels are the decoded
    /// CPU frame itself.
    #[test]
    fn decoded_sources_keep_the_newest_decoded_frame() {
        if !ffmpeg_available() {
            return;
        }
        let Some(runtime) = runtime() else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let path = clip(directory.path(), 12);
        let adapter = Adapter::new(fm_codec_ffmpeg::Config {
            allowed_root: Some(directory.path().to_owned()),
            ..fm_codec_ffmpeg::Config::default()
        })
        .unwrap();
        let clock_domain = ClockDomainId::new(NonZeroU128::new(78).unwrap());
        let media = input(3);
        let mut playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                Some(&adapter),
                [NativeResolvedSource::LocalVideo { input: media, path }],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let latest = playback.latest_frames();
        let ring = u64::from(NativeSourceLimits::DEFAULT_MAX_VIDEO_FRAMES_PER_SOURCE.get());
        assert_eq!(sequence(&latest, media), Some(ring - 1));
        let newest = latest.get(media).unwrap();
        let plane = newest.payload().plane(0).unwrap();
        assert_eq!(newest.payload().dimensions().width(), 2);
        // Frame 7 is red 7 (BGRA or RGBA, the red byte is 7 either way).
        assert!(plane.bytes()[..4].contains(&7), "{:?}", &plane.bytes()[..4]);

        // Playing on refills the ring; the newest frame follows the decode.
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut frame = 0_u64;
        while sequence(&latest, media) != Some(11) {
            assert!(Instant::now() < deadline, "the refill never arrived");
            frame = (frame + 1).min(11);
            runtime
                .service_source_playback_blocking(
                    &mut playback,
                    ClockTime::from_nanos(frame * 1_000_000_000 / 30),
                )
                .unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Live and retained sources keep the frame they were seeded or last
    /// ingested with; a snapshot is unaffected by later frames.
    #[test]
    fn live_and_retained_sources_keep_their_newest_frame() {
        let Some(runtime) = runtime() else {
            return;
        };
        let clock_domain = ClockDomainId::new(NonZeroU128::new(5).unwrap());
        let live_domain = ClockDomainId::new(NonZeroU128::new(6).unwrap());
        let frame = |domain, sequence: u64, rgba: [u8; 4]| {
            let pts = i64::try_from(sequence).unwrap() * 40_000_000;
            let timing = MediaTiming::new(
                OriginalTimestamp::new(
                    MediaTimestamp::new(pts),
                    TimeBase::new(1, 1_000_000_000).unwrap(),
                ),
                NormalizedTimestamp::from_nanos(pts),
                NormalizedDuration::from_nanos(40_000_000).unwrap(),
                domain,
                SequenceNumber::new(sequence),
            )
            .unwrap();
            let payload = fm_frame::CpuVideoPayload::new(
                fm_frame::PixelFormat::Rgba8,
                fm_frame::VideoDimensions::new(2, 2).unwrap(),
                vec![fm_frame::CpuVideoPlane::new(8, rgba.repeat(4)).unwrap()],
            )
            .unwrap();
            CpuVideoFrame::new(timing, payload)
                .with_metadata(fm_frame::VideoFrameMetadata::new(
                    fm_frame::ColorMetadata {
                        primaries: fm_frame::ColorPrimaries::Bt709,
                        transfer: fm_frame::TransferFunction::Srgb,
                        matrix: fm_frame::MatrixCoefficients::Identity,
                        range: fm_frame::SignalRange::Full,
                        chroma_location: fm_frame::ChromaLocation::Center,
                    },
                    Some(fm_frame::AlphaMode::Straight),
                ))
                .unwrap()
        };
        let still = frame(clock_domain, 0, [255, 0, 0, 255]);
        let seed = frame(live_domain, 1, [0, 0, 255, 255]);
        let mut playback = runtime
            .preflight_resolved_source_playback_mixed_blocking(
                None,
                [
                    NativeResolvedSource::RetainedFrame {
                        input: input(1),
                        frame: still.clone(),
                    },
                    NativeResolvedSource::LiveFrame {
                        input: input(2),
                        frame: seed.clone(),
                    },
                ],
                clock_domain,
                StreamSelector::Best,
                NativeSourceLimits::default(),
            )
            .unwrap();
        let latest = playback.latest_frames();
        let before = latest.snapshot();
        assert_eq!(before.len(), 2);
        assert_eq!(*before[&input(1)], still);
        assert_eq!(*before[&input(2)], seed);
        let next = frame(live_domain, 2, [0, 255, 0, 255]);
        runtime
            .ingest_live_video_frame_blocking(&mut playback, input(2), next.clone())
            .unwrap();
        assert_eq!(latest.get(input(2)).as_deref(), Some(&next));
        assert_eq!(*before[&input(2)], seed, "snapshots are unaffected");
        assert_eq!(latest.get(input(1)).as_deref(), Some(&still));
        assert!(latest.get(input(9)).is_none());
    }
}
