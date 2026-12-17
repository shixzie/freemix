//! SW-011 native multiview overlay parity: the GPU overlay pass applies
//! labels, tally borders, clocks, and stereo audio meters over a composed
//! grid with the same built-in 5x7 bitmap font, clipping, and integer blend
//! as the CPU reference.
//!
//! Runs on any available wgpu adapter (including software Vulkan such as
//! lavapipe). Without an adapter the tests skip, unless
//! `FM_REQUIRE_NATIVE_MEDIA=1` makes that a failure.

#![cfg(feature = "native-wgpu")]

use std::{
    future::Future,
    num::NonZeroU128,
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    thread,
};

use fm_color::{NativeImportNormalizer, srgb_from_linear};
use fm_compositor::{
    ConfidenceMode, FitPolicy, GridCell, GridLayout, MultiviewAudioMeter, MultiviewDefinition,
    MultiviewOverlayState, MultiviewOverlays, MultiviewSource, MultiviewTally, MultiviewView,
    NativeMultiviewOverlayRenderer, Rgba8, plan_multiview_view,
    render_multiview_frame_view_with_overlays,
};
use fm_frame::{
    AlphaMode, ChromaLocation, ClockDomainId, ColorMetadata, ColorPrimaries, CpuVideoFrame,
    CpuVideoPayload, CpuVideoPlane, MatrixCoefficients, MediaTimestamp, MediaTiming,
    NormalizedDuration, NormalizedTimestamp, OriginalTimestamp, PixelFormat, SequenceNumber,
    SignalRange, TimeBase, TransferFunction, VideoDimensions, VideoFrameMetadata,
};
use fm_gpu::{NativeBackend, NativeContext, NativeTextureReadback, TextureFormat};
use fm_types::InputId;
use fm_video::{ImageFrame, solid_color};
use half::f16;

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

fn native_context(test: &str) -> Option<NativeContext> {
    match block_on(NativeContext::new([
        NativeBackend::Vulkan,
        NativeBackend::Metal,
        NativeBackend::Dx12,
        NativeBackend::Gl,
    ])) {
        Ok(context) => {
            eprintln!("{test}: adapter {:?}", context.adapter_info());
            Some(context)
        }
        Err(error) => {
            assert!(
                std::env::var("FM_REQUIRE_NATIVE_MEDIA").as_deref() != Ok("1"),
                "FM_REQUIRE_NATIVE_MEDIA=1: {error}"
            );
            eprintln!("{test} skipped: no native adapter ({error})");
            None
        }
    }
}

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn srgb_frame(image: &ImageFrame) -> CpuVideoFrame {
    let timing = MediaTiming::new(
        OriginalTimestamp::new(MediaTimestamp::new(1), TimeBase::new(1, 1_000).unwrap()),
        NormalizedTimestamp::from_nanos(1_000_000),
        NormalizedDuration::from_nanos(1_000_000).unwrap(),
        ClockDomainId::new(NonZeroU128::new(23).unwrap()),
        SequenceNumber::new(1),
    )
    .unwrap();
    let payload = CpuVideoPayload::new(
        PixelFormat::Rgba8,
        VideoDimensions::new(image.width(), image.height()).unwrap(),
        vec![
            CpuVideoPlane::new(
                usize::try_from(image.width()).unwrap() * 4,
                image.pixels().to_vec(),
            )
            .unwrap(),
        ],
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

fn read_working(readback: &NativeTextureReadback) -> Vec<[f32; 4]> {
    assert_eq!(readback.format, TextureFormat::Rgba16Float);
    readback
        .bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|pixel| {
            core::array::from_fn(|component| {
                f16::from_le_bytes([pixel[component * 2], pixel[component * 2 + 1]]).to_f32()
            })
        })
        .collect()
}

/// Straightens a premultiplied working pixel and encodes it as sRGB 8-bit
/// BT.709 with the SDR output transform's matrix.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn straight_display(pixel: [f32; 4]) -> [u8; 4] {
    let [r, g, b, a] = pixel;
    let alpha = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
    if a <= 0.0 {
        return [0, 0, 0, alpha];
    }
    let (r, g, b) = (r / a, g / a, b / a);
    let rec709 = [
        1.660_491 * r - 0.587_641 * g - 0.072_850 * b,
        -0.124_550 * r + 1.132_9 * g - 0.008_349 * b,
        -0.018_151 * r - 0.100_579 * g + 1.118_73 * b,
    ];
    let encode = |linear: f32| (srgb_from_linear(linear.clamp(0.0, 1.0)) * 255.0).round() as u8;
    [
        encode(rec709[0]),
        encode(rec709[1]),
        encode(rec709[2]),
        alpha,
    ]
}

fn solid(width: u32, height: u32, color: [u8; 4]) -> ImageFrame {
    solid_color(
        width,
        height,
        Rgba8::new(color[0], color[1], color[2], color[3]),
    )
    .unwrap()
}

fn cells_for(
    definition: &MultiviewDefinition,
    view: MultiviewView,
    width: u32,
    height: u32,
) -> (Vec<GridCell>, Vec<MultiviewSource>) {
    let plan = plan_multiview_view(definition, view, width, height).unwrap();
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
        .collect();
    let sources = plan.cells().iter().map(|cell| cell.source).collect();
    (cells, sources)
}

fn check_overlay_parity(
    test: &str,
    definition: &MultiviewDefinition,
    sources: &[(MultiviewSource, ImageFrame)],
    overlays: &MultiviewOverlayState,
) {
    let Some(context) = native_context(test) else {
        return;
    };
    block_on(async {
        let normalizer = NativeImportNormalizer::new(&context).await.unwrap();
        let renderer = NativeMultiviewOverlayRenderer::new(&context).await.unwrap();
        let canvas = sources[0].1.width();
        let height = sources[0].1.height();
        let resolve = |source: MultiviewSource| {
            sources
                .iter()
                .find(|(candidate, _)| *candidate == source)
                .map(|(_, frame)| frame)
        };
        let mut plain = definition.clone();
        plain.overlays = MultiviewOverlays::NONE;
        plain.audio_meters.clear();
        let base = render_multiview_frame_view_with_overlays(
            &plain,
            canvas,
            height,
            Rgba8::new(0, 0, 0, 255),
            0,
            FitPolicy::Fit,
            MultiviewView::Multiview,
            overlays,
            resolve,
        )
        .unwrap();
        let working = normalizer
            .normalize(&context, &srgb_frame(&base))
            .await
            .unwrap();
        let (cells, cell_sources) = cells_for(definition, MultiviewView::Multiview, canvas, height);
        let overlaid = renderer
            .render(
                &context,
                working.texture(),
                &cells,
                &cell_sources,
                definition.overlays,
                &definition.audio_meters,
                overlays,
            )
            .await
            .unwrap();
        let readback = context.readback(&overlaid).await.unwrap();
        let actual = read_working(&readback);
        let expected = render_multiview_frame_view_with_overlays(
            definition,
            canvas,
            height,
            Rgba8::new(0, 0, 0, 255),
            0,
            FitPolicy::Fit,
            MultiviewView::Multiview,
            overlays,
            resolve,
        )
        .unwrap();
        assert_eq!(actual.len(), expected.pixels().len() / 4);
        for (index, (pixel, expected)) in actual
            .iter()
            .zip(expected.pixels().as_chunks::<4>().0)
            .enumerate()
        {
            let actual = straight_display(*pixel);
            for channel in 0..4 {
                assert!(
                    actual[channel].abs_diff(expected[channel]) <= 3,
                    "{test}: pixel {index} channel {channel}: GPU {actual:?} CPU {expected:?}"
                );
            }
        }
    });
}

#[test]
fn native_overlay_matches_cpu_for_tally_labels_clock_and_meters() {
    let program = solid(64, 36, [200, 30, 30, 255]);
    let preview = solid(64, 36, [30, 60, 200, 255]);
    let input7 = solid(64, 36, [210, 180, 40, 255]);
    let input9 = solid(64, 36, [40, 180, 120, 255]);
    let definition = MultiviewDefinition::new(
        "overlays",
        GridLayout::two_by_two(),
        vec![
            MultiviewSource::Program,
            MultiviewSource::Preview,
            MultiviewSource::Input(input(7)),
            MultiviewSource::Input(input(9)),
        ],
        ConfidenceMode::None,
        MultiviewOverlays::ALL,
    )
    .unwrap()
    .with_audio_meters(vec![
        MultiviewSource::Program,
        MultiviewSource::Input(input(7)),
    ]);
    let state = MultiviewOverlayState::new()
        .with_label(MultiviewSource::Program, "CAM 1")
        .with_label(MultiviewSource::Input(input(7)), "HOST")
        .with_label(MultiviewSource::Preview, "")
        .with_tally(MultiviewSource::Program, MultiviewTally::Program)
        .with_tally(MultiviewSource::Preview, MultiviewTally::Preview)
        .with_tally(MultiviewSource::Input(input(7)), MultiviewTally::Program)
        .with_meter(MultiviewSource::Program, MultiviewAudioMeter::new(255, 128))
        .with_meter(
            MultiviewSource::Input(input(7)),
            MultiviewAudioMeter::new(64, 200),
        )
        .with_clock("12:34:56");
    check_overlay_parity(
        "native_overlay_matches_cpu_for_tally_labels_clock_and_meters",
        &definition,
        &[
            (MultiviewSource::Program, program),
            (MultiviewSource::Preview, preview),
            (MultiviewSource::Input(input(7)), input7),
            (MultiviewSource::Input(input(9)), input9),
        ],
        &state,
    );
}

#[test]
fn native_overlay_matches_cpu_for_tiny_canvas_and_confidence_view() {
    let tiny = solid(1, 1, [20, 30, 40, 255]);
    let definition = MultiviewDefinition::new(
        "tiny",
        GridLayout::one_by_one(),
        vec![MultiviewSource::Program],
        ConfidenceMode::None,
        MultiviewOverlays::ALL,
    )
    .unwrap();
    let state = MultiviewOverlayState::new()
        .with_label(MultiviewSource::Program, "A VERY LONG LABEL")
        .with_tally(MultiviewSource::Program, MultiviewTally::Program)
        .with_meter(MultiviewSource::Program, MultiviewAudioMeter::new(255, 255))
        .with_clock("12:34:56");
    check_overlay_parity(
        "native_overlay_matches_cpu_for_tiny_canvas_and_confidence_view",
        &definition,
        &[(MultiviewSource::Program, tiny)],
        &state,
    );

    let program = solid(32, 18, [200, 30, 30, 255]);
    let preview = solid(32, 18, [30, 60, 200, 255]);
    let input7 = solid(32, 18, [210, 180, 40, 255]);
    let confidence = MultiviewDefinition::new(
        "confidence",
        GridLayout::new(3, 1).unwrap(),
        vec![
            MultiviewSource::Program,
            MultiviewSource::Preview,
            MultiviewSource::Input(input(7)),
        ],
        ConfidenceMode::SingleInput(input(7)),
        MultiviewOverlays::ALL,
    )
    .unwrap();
    let state = MultiviewOverlayState::new()
        .with_label(MultiviewSource::Input(input(7)), "CONF")
        .with_tally(MultiviewSource::Input(input(7)), MultiviewTally::Program)
        .with_meter(
            MultiviewSource::Input(input(7)),
            MultiviewAudioMeter::new(255, 64),
        )
        .with_clock("00:00:01");
    check_overlay_parity(
        "native_overlay_confidence_view",
        &confidence,
        &[
            (MultiviewSource::Program, program),
            (MultiviewSource::Preview, preview),
            (MultiviewSource::Input(input(7)), input7),
        ],
        &state,
    );
}
