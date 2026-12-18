//! Audio source state, telemetry, decode worker, validation/timing helpers,
//! and pushed-audio layout mapping.

use std::{
    collections::{BTreeMap, VecDeque},
    num::{NonZeroU32, NonZeroUsize},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

use fm_audio::{
    AUX_BUS_COUNT, AudioCadenceOrigin, AudioRenderPlan, AudioSilenceSpan, ChannelMeter,
    ClockMappedAudioSynchronizer, LoudnessMeter, LoudnessReading, MasterAudioInterval, MixBus,
};
use fm_clock::ClockDomainId as MappingClockDomainId;
use fm_codec_ffmpeg::{DecodedAudioWindow, LocalAudioDecoder};
use fm_frame::{
    AudioBlock, ClockDomainId, MediaTimestamp, MediaTiming, NormalizedDuration,
    NormalizedTimestamp, OriginalTimestamp, SequenceNumber,
};
use fm_types::{FrameRate, InputId, OutputId, TimeBase};

use super::master::MAX_MIX_AUDIO_HISTORY;
use super::{NativeAudioLimits, NativeMasterError};

/// Audio a frame-driven producer hands the Master for each engine frame
/// instead of a decoded stream: a transport-controlled media file (IN-003),
/// whose samples follow the engine's seeks, loops, and rate.
#[derive(Debug, Default)]
pub(in crate::native_media) struct PushedAudio {
    /// Each frame's planes in the Master channel layout at the producer's
    /// sample rate, by engine frame, oldest first.
    pub(in crate::native_media) frames: BTreeMap<u64, Vec<Vec<f32>>>,
}

/// Engine frames of pushed audio a source holds at most; older ones drop.
pub(super) const MAX_PUSHED_AUDIO_FRAMES: usize = 8;

#[derive(Debug)]
pub(in crate::native_media) struct NativeAudioSource {
    pub(super) explicit_silence: bool,
    /// `Some` for a pushed source (see [`PushedAudio`]), which never has a
    /// synchronizer.
    pub(in crate::native_media) pushed: Option<PushedAudio>,
    pub(in crate::native_media) synchronizer: Option<ClockMappedAudioSynchronizer>,
    pub(in crate::native_media) timeline_origin: AudioCadenceOrigin,
    pub(in crate::native_media) next_sample: u64,
    pub(in crate::native_media) next_sequence: u64,
    pub(in crate::native_media) audio_start_master_sample: u64,
    pub(super) end_of_stream: bool,
    pub(in crate::native_media) in_flight: Option<NativeAudioReservation>,
    pub(super) decode_generation: u64,
    pub(super) restart_decode: bool,
    pub(super) restart_sample: u64,
    pub(super) restart_sequence: u64,
    pub(super) restart_target_ordinal: usize,
}

impl NativeAudioSource {
    pub(in crate::native_media) fn silence() -> Self {
        Self {
            explicit_silence: true,
            pushed: None,
            synchronizer: None,
            timeline_origin: AudioCadenceOrigin::new(NormalizedTimestamp::from_nanos(0), 0),
            next_sample: 0,
            next_sequence: 0,
            audio_start_master_sample: 0,
            end_of_stream: true,
            in_flight: None,
            decode_generation: 0,
            restart_decode: false,
            restart_sample: 0,
            restart_sequence: 0,
            restart_target_ordinal: 0,
        }
    }

    pub(in crate::native_media) fn decoded(
        synchronizer: ClockMappedAudioSynchronizer,
        timeline_origin: AudioCadenceOrigin,
        page: ValidatedAudioPage,
        audio_start_master_sample: u64,
        end_of_stream: bool,
        restart_target_ordinal: usize,
        restart_sequence: u64,
    ) -> Self {
        let restart_sample = synchronizer.source_origin().sample_index();
        Self {
            explicit_silence: false,
            pushed: None,
            synchronizer: Some(synchronizer),
            timeline_origin,
            next_sample: page.next_sample,
            next_sequence: page.next_sequence,
            audio_start_master_sample,
            end_of_stream,
            in_flight: None,
            decode_generation: 0,
            restart_decode: false,
            restart_sample,
            restart_sequence,
            restart_target_ordinal,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::native_media) struct NativeAudioCharge {
    pub(in crate::native_media) blocks: usize,
    pub(in crate::native_media) samples: usize,
    pub(in crate::native_media) bytes: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) struct NativeAudioReservation {
    pub(in crate::native_media) count: NonZeroU32,
    pub(in crate::native_media) charge: NativeAudioCharge,
    pub(in crate::native_media) generation: u64,
}

/// Mutation-point pressure and alignment telemetry for native audio.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NativeAudioTelemetry {
    pub reservation_requests: u64,
    pub reserved_blocks: usize,
    pub reserved_samples: usize,
    pub reserved_bytes: usize,
    pub peak_reserved_blocks: usize,
    pub peak_reserved_samples: usize,
    pub peak_reserved_bytes: usize,
    pub source_stalls: u64,
    pub positioned_blocks: u64,
    pub positioned_samples: u64,
    pub leading_silence_samples: u64,
    pub eos_padding_blocks: u64,
    pub eos_padding_samples: u64,
    pub peak_retained_blocks: usize,
    pub peak_retained_samples: usize,
    pub peak_retained_bytes: usize,
}

impl NativeAudioTelemetry {
    pub(super) fn merge(&mut self, other: Self) {
        self.reservation_requests = self
            .reservation_requests
            .saturating_add(other.reservation_requests);
        self.reserved_blocks = self.reserved_blocks.saturating_add(other.reserved_blocks);
        self.reserved_samples = self.reserved_samples.saturating_add(other.reserved_samples);
        self.reserved_bytes = self.reserved_bytes.saturating_add(other.reserved_bytes);
        self.peak_reserved_blocks = self
            .peak_reserved_blocks
            .saturating_add(other.peak_reserved_blocks);
        self.peak_reserved_samples = self
            .peak_reserved_samples
            .saturating_add(other.peak_reserved_samples);
        self.peak_reserved_bytes = self
            .peak_reserved_bytes
            .saturating_add(other.peak_reserved_bytes);
        self.source_stalls = self.source_stalls.saturating_add(other.source_stalls);
        self.positioned_blocks = self
            .positioned_blocks
            .saturating_add(other.positioned_blocks);
        self.positioned_samples = self
            .positioned_samples
            .saturating_add(other.positioned_samples);
        self.leading_silence_samples = self
            .leading_silence_samples
            .saturating_add(other.leading_silence_samples);
        self.eos_padding_blocks = self
            .eos_padding_blocks
            .saturating_add(other.eos_padding_blocks);
        self.eos_padding_samples = self
            .eos_padding_samples
            .saturating_add(other.eos_padding_samples);
        self.peak_retained_blocks = self
            .peak_retained_blocks
            .saturating_add(other.peak_retained_blocks);
        self.peak_retained_samples = self
            .peak_retained_samples
            .saturating_add(other.peak_retained_samples);
        self.peak_retained_bytes = self
            .peak_retained_bytes
            .saturating_add(other.peak_retained_bytes);
    }
}

pub(in crate::native_media) struct NativeAudioScratch {
    pub(in crate::native_media) rendered: BTreeMap<InputId, Vec<Vec<f32>>>,
    /// Samples of the last rendered frame in each `rendered` plane (OR-012).
    pub(in crate::native_media) rendered_samples: usize,
    pub(in crate::native_media) mix: Vec<Vec<f32>>,
    pub(in crate::native_media) plans: Vec<(InputId, AudioRenderPlan)>,
    pub(super) uncovered: Vec<InputId>,
    pub(super) padding_requests: Vec<(InputId, u64)>,
    pub(in crate::native_media) padding_spans: Vec<AudioSilenceSpan>,
    pub(in crate::native_media) padding_sources: Vec<StagedAudioPadding>,
    pub(super) completed: Vec<NativeAudioDecodeResult>,
    pub(super) validated: Vec<ValidatedCompletedAudioPage>,
    pub(super) inputs: Vec<InputId>,
    pub(super) meter_inputs: Vec<InputId>,
    pub(super) master_meters: Vec<ChannelMeter>,
    pub(super) input_meters: Vec<ChannelMeter>,
    /// The monitor (headphone) bus of the last render (AU-001): metered,
    /// reported, and played on the monitor output device when one is chosen.
    pub(super) monitor: Vec<Vec<f32>>,
    pub(super) monitor_meters: Vec<ChannelMeter>,
    /// Whether the last render's monitor bus carried a PFL/AFL solo.
    pub(super) monitor_solo: bool,
    /// Aux buses A–G of the last render (AU-002), bus-major, and their
    /// meters.
    pub(super) aux: Vec<Vec<f32>>,
    pub(super) aux_meters: Vec<ChannelMeter>,
    /// The aux feeds of outputs that leave one strip out (AU-002
    /// mix-minus), feed-major, with each feed's bus and strip.
    pub(super) aux_mix_minus: Vec<Vec<f32>>,
    pub(super) aux_mix_minus_meters: Vec<ChannelMeter>,
    pub(super) aux_mix_minus_configs: Vec<(MixBus, InputId)>,
    /// The output each `aux_mix_minus_configs` feed belongs to.
    pub(super) aux_mix_minus_outputs: Vec<OutputId>,
    pub(super) meter_frame: Option<(u64, u64, u64)>,
    /// The gain reduction of every running DSP chain at the last taken
    /// interval (AU-005): Master (`None`) first, then ascending inputs.
    pub(super) dynamics: Vec<(Option<InputId>, fm_audio::DspDynamicsReading)>,
    /// One loudness meter per `loudness_inputs` entry, in the Master layout
    /// (AU-005), built on the first render and when the strips change.
    pub(super) input_loudness: Vec<LoudnessMeter>,
    pub(super) loudness_inputs: Vec<InputId>,
    /// The Master loudness meter, fed the final Program mix.
    pub(super) master_loudness: Option<LoudnessMeter>,
    /// The loudness readings at the last taken interval: Master (`None`)
    /// first, then ascending inputs.
    pub(super) loudness: Vec<(Option<InputId>, LoudnessReading)>,
    /// Silent planes a stinger that replaces Program inserts while its clip
    /// has no audio.
    pub(super) silence: Vec<Vec<f32>>,
}

/// Borrowed meter values for one completed native Master interval.
pub struct NativeAudioMeters<'a> {
    pub frame: u64,
    pub start_sample: u64,
    pub end_sample: u64,
    pub channels: usize,
    pub master: &'a [ChannelMeter],
    pub inputs: &'a [InputId],
    pub input_meters: &'a [ChannelMeter],
    /// The monitor bus, in Master channel order (AU-001).
    pub monitor: &'a [ChannelMeter],
    /// Whether the monitor bus carried a PFL/AFL solo rather than Master.
    pub monitor_solo: bool,
    /// The monitor bus samples of the interval, one plane per Master
    /// channel; the first `end_sample - start_sample` samples are valid.
    pub monitor_planes: &'a [Vec<f32>],
    /// The Master sample rate, in hertz.
    pub sample_rate: u32,
    /// The gain reduction of every DSP chain with a running dynamics stage
    /// (AU-005): the Master (`None`) first, then ascending inputs.
    pub dynamics: &'a [(Option<InputId>, fm_audio::DspDynamicsReading)],
    /// BS.1770 loudness and true peak (AU-005): the Master (`None`) first,
    /// then every strip, ascending.
    pub loudness: &'a [(Option<InputId>, LoudnessReading)],
    /// Every aux bus's meters, bus A first, each in Master channel order
    /// (Protocol 2.120, AU-002).
    pub aux: &'a [ChannelMeter],
    /// Every aux bus's samples, bus-major, one plane per Master channel; the
    /// first `end_sample - start_sample` samples are valid (AU-002).
    pub aux_planes: &'a [Vec<f32>],
}

pub(in crate::native_media) struct StagedAudioPadding {
    pub(super) input: InputId,
    pub(super) span_start: usize,
    pub(super) span_end: usize,
    pub(super) page: ValidatedAudioPage,
}

pub(super) struct ValidatedCompletedAudioPage {
    pub(super) input: InputId,
    pub(super) reservation: NativeAudioReservation,
    pub(super) window: DecodedAudioWindow,
    pub(super) page: ValidatedAudioPage,
}

impl NativeAudioScratch {
    pub(in crate::native_media) fn new(
        channels: usize,
        samples: usize,
        sources: &BTreeMap<InputId, NativeAudioSource>,
        padding_blocks: usize,
    ) -> Self {
        let rendered = sources
            .iter()
            .filter_map(|(&input, source)| {
                source.synchronizer.as_ref().map(|synchronizer| {
                    (
                        input,
                        vec![vec![0.0; samples]; synchronizer.channel_layout().channels().len()],
                    )
                })
            })
            .collect();
        let source_count = sources.len();
        let meter_inputs = sources.keys().copied().collect::<Vec<_>>();
        Self {
            rendered,
            rendered_samples: 0,
            mix: vec![vec![0.0; samples]; channels],
            plans: Vec::with_capacity(source_count),
            uncovered: Vec::with_capacity(source_count),
            padding_requests: Vec::with_capacity(source_count),
            padding_spans: Vec::with_capacity(padding_blocks),
            padding_sources: Vec::with_capacity(source_count),
            completed: Vec::with_capacity(source_count),
            validated: Vec::with_capacity(source_count),
            inputs: Vec::with_capacity(source_count),
            master_meters: vec![ChannelMeter::default(); channels],
            input_meters: vec![ChannelMeter::default(); source_count * channels],
            monitor: vec![vec![0.0; samples]; channels],
            monitor_meters: vec![ChannelMeter::default(); channels],
            monitor_solo: false,
            aux: vec![vec![0.0; samples]; AUX_BUS_COUNT * channels],
            aux_meters: vec![ChannelMeter::default(); AUX_BUS_COUNT * channels],
            aux_mix_minus: Vec::new(),
            aux_mix_minus_meters: Vec::new(),
            aux_mix_minus_configs: Vec::new(),
            aux_mix_minus_outputs: Vec::new(),
            dynamics: Vec::with_capacity(source_count + 1),
            input_loudness: Vec::new(),
            loudness_inputs: Vec::new(),
            master_loudness: None,
            loudness: Vec::with_capacity(source_count + 1),
            silence: vec![vec![0.0; samples]; channels],
            meter_inputs,
            meter_frame: None,
        }
    }
}

impl NativeAudioCharge {
    pub(super) fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            blocks: self.blocks.checked_add(other.blocks)?,
            samples: self.samples.checked_add(other.samples)?,
            bytes: self.bytes.checked_add(other.bytes)?,
        })
    }

    pub(super) fn checked_sub(self, other: Self) -> Option<Self> {
        Some(Self {
            blocks: self.blocks.checked_sub(other.blocks)?,
            samples: self.samples.checked_sub(other.samples)?,
            bytes: self.bytes.checked_sub(other.bytes)?,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::native_media) struct NativeAudioDecodeRequest {
    pub(super) input: InputId,
    pub(super) count: NonZeroU32,
    pub(super) max_samples: usize,
    pub(super) max_bytes: usize,
    pub(super) generation: u64,
    pub(super) restart: bool,
    pub(super) restart_target_ordinal: usize,
    pub(super) max_position_blocks: usize,
}

#[derive(Debug)]
pub(in crate::native_media) struct NativeAudioDecodeResult {
    pub(super) input: InputId,
    pub(super) reservation: NativeAudioReservation,
    pub(super) positioned_blocks: u64,
    pub(super) positioned_samples: u64,
    pub(super) window: Result<DecodedAudioWindow, fm_codec_ffmpeg::Error>,
}

pub(in crate::native_media) struct NativeAudioDecodeWorker {
    pub(super) requests: Option<SyncSender<NativeAudioDecodeRequest>>,
    pub(super) results: Receiver<NativeAudioDecodeResult>,
    thread: Option<thread::JoinHandle<()>>,
}

impl NativeAudioDecodeWorker {
    pub(in crate::native_media) fn spawn(
        mut decoders: BTreeMap<InputId, LocalAudioDecoder>,
    ) -> Result<Self, NativeMasterError> {
        let capacity = decoders.len().max(1);
        let (request_sender, request_receiver) =
            mpsc::sync_channel::<NativeAudioDecodeRequest>(capacity);
        let (result_sender, result_receiver) =
            mpsc::sync_channel::<NativeAudioDecodeResult>(capacity);
        let worker = thread::Builder::new()
            .name("freemix-native-audio-decode".to_owned())
            .spawn(move || {
                while let Ok(request) = request_receiver.recv() {
                    let mut positioned_blocks = 0;
                    let mut positioned_samples = 0;
                    let window = decoders
                        .get_mut(&request.input)
                        .ok_or(fm_codec_ffmpeg::Error::InvalidConfig)
                        .and_then(|decoder| {
                            if request.restart {
                                decoder.restart();
                                let position = decoder.skip_complete_blocks_to_sample_bounded(
                                    request.restart_target_ordinal,
                                    request.max_position_blocks,
                                )?;
                                positioned_blocks =
                                    u64::try_from(position.skipped_blocks).unwrap_or(u64::MAX);
                                positioned_samples =
                                    u64::try_from(position.skipped_samples).unwrap_or(u64::MAX);
                            }
                            decoder.decode_up_to_bounded(
                                request.count,
                                request.max_samples,
                                request.max_bytes,
                            )
                        });
                    if result_sender
                        .send(NativeAudioDecodeResult {
                            input: request.input,
                            reservation: NativeAudioReservation {
                                count: request.count,
                                charge: NativeAudioCharge {
                                    blocks: usize::try_from(request.count.get())
                                        .unwrap_or(usize::MAX),
                                    samples: request.max_samples,
                                    bytes: request.max_bytes,
                                },
                                generation: request.generation,
                            },
                            positioned_blocks,
                            positioned_samples,
                            window,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|_| NativeMasterError::WorkerUnavailable)?;
        Ok(Self {
            requests: Some(request_sender),
            results: result_receiver,
            thread: Some(worker),
        })
    }

    pub(super) fn disconnected_error(&mut self) -> NativeMasterError {
        self.requests.take();
        match self.thread.take().map(thread::JoinHandle::join) {
            Some(Err(_)) => NativeMasterError::WorkerPanicked,
            Some(Ok(())) | None => NativeMasterError::WorkerDisconnected,
        }
    }
}

impl Drop for NativeAudioDecodeWorker {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::native_media) struct ValidatedAudioPage {
    pub(in crate::native_media) next_sample: u64,
    pub(in crate::native_media) next_sequence: u64,
    pub(in crate::native_media) charge: NativeAudioCharge,
}

pub(super) fn validate_audio_limits(
    limits: NativeAudioLimits,
    channels: usize,
) -> Result<(), NativeMasterError> {
    let page_blocks = usize::try_from(limits.max_blocks_per_page.get()).unwrap_or(usize::MAX);
    let source_blocks = usize::try_from(limits.max_blocks_per_source.get()).unwrap_or(usize::MAX);
    if page_blocks > source_blocks
        || limits.max_samples_per_page == 0
        || limits.max_retained_blocks == 0
        || limits.max_retained_samples < limits.max_samples_per_page
        || limits.max_retained_bytes < audio_sample_bytes(limits.max_samples_per_page, channels)?
        || limits.max_position_blocks == 0
        || limits.max_leading_silence_samples == 0
        || limits.sink_blocks == 0
    {
        return Err(NativeMasterError::InvalidLimits);
    }
    Ok(())
}

pub(super) fn validate_audio_window_contract(
    input: InputId,
    window: &DecodedAudioWindow,
    requested: NonZeroU32,
) -> Result<(), NativeMasterError> {
    let requested = usize::try_from(requested.get()).unwrap_or(usize::MAX);
    if window.blocks.len() > requested
        || (window.blocks.is_empty() && !window.end_of_stream)
        || (!window.end_of_stream && window.blocks.len() != requested)
    {
        return Err(NativeMasterError::DecodeContract { input });
    }
    Ok(())
}

pub(in crate::native_media) fn validate_audio_page(
    input: InputId,
    source: &NativeAudioSource,
    blocks: &[AudioBlock],
    clock_domain: ClockDomainId,
) -> Result<ValidatedAudioPage, NativeMasterError> {
    let synchronizer = source
        .synchronizer
        .as_ref()
        .ok_or(NativeMasterError::InvalidFormat)?;
    let page = validate_audio_blocks(
        input,
        blocks,
        synchronizer.source_rate(),
        synchronizer.channel_layout(),
        source.timeline_origin,
        source.next_sample,
        source.next_sequence,
        clock_domain,
    )?;
    synchronizer.preflight_push_batch(blocks)?;
    Ok(page)
}

pub(super) fn validate_initial_audio_page(
    input: InputId,
    blocks: &[AudioBlock],
    timeline_origin: AudioCadenceOrigin,
    source_origin_sample: u64,
    clock_domain: ClockDomainId,
) -> Result<ValidatedAudioPage, NativeMasterError> {
    let first = blocks
        .first()
        .ok_or(NativeMasterError::InvalidTimeline { input })?;
    validate_audio_blocks(
        input,
        blocks,
        first.sample_rate(),
        first.channel_layout(),
        timeline_origin,
        source_origin_sample,
        first.timing().sequence().get(),
        clock_domain,
    )
}

#[allow(clippy::too_many_arguments)]
fn validate_audio_blocks(
    input: InputId,
    blocks: &[AudioBlock],
    sample_rate: fm_types::SampleRate,
    channel_layout: &fm_types::ChannelLayout,
    timeline_origin: AudioCadenceOrigin,
    mut next_sample: u64,
    mut next_sequence: u64,
    clock_domain: ClockDomainId,
) -> Result<ValidatedAudioPage, NativeMasterError> {
    let mut charge = NativeAudioCharge::default();
    for block in blocks {
        if block.sample_rate() != sample_rate
            || block.channel_layout() != channel_layout
            || block.timing().clock_domain() != clock_domain
            || block.timing().sequence().get() != next_sequence
        {
            return Err(NativeMasterError::InvalidTimeline { input });
        }
        let raw_start = original_timestamp_samples(block.timing(), sample_rate.hertz())
            .ok_or(NativeMasterError::InvalidTimeline { input })?;
        let relative_start = cadence_sample_at_timestamp(
            timeline_origin,
            block.timing().presentation_timestamp().as_nanos(),
            sample_rate.hertz(),
        )?;
        if relative_start != next_sample {
            return Err(NativeMasterError::InvalidTimeline { input });
        }
        let sample_count = block.sample_count();
        let sample_count_u64 = u64::try_from(sample_count)
            .map_err(|_| NativeMasterError::InvalidTimeline { input })?;
        let end_sample = next_sample
            .checked_add(sample_count_u64)
            .ok_or(NativeMasterError::InvalidTimeline { input })?;
        validate_block_normalized_timing(block, raw_start, sample_rate.hertz(), input)?;
        charge = charge
            .checked_add(NativeAudioCharge {
                blocks: 1,
                samples: sample_count,
                bytes: audio_sample_bytes(sample_count, channel_layout.channels().len())?,
            })
            .ok_or(NativeMasterError::BoundsExceeded)?;
        next_sample = end_sample;
        next_sequence = next_sequence
            .checked_add(1)
            .ok_or(NativeMasterError::InvalidTimeline { input })?;
    }
    Ok(ValidatedAudioPage {
        next_sample,
        next_sequence,
        charge,
    })
}

fn validate_block_normalized_timing(
    block: &AudioBlock,
    raw_start_sample: i128,
    sample_rate: u32,
    input: InputId,
) -> Result<(), NativeMasterError> {
    let raw_end_sample = raw_start_sample
        .checked_add(
            i128::try_from(block.sample_count())
                .map_err(|_| NativeMasterError::InvalidTimeline { input })?,
        )
        .ok_or(NativeMasterError::InvalidTimeline { input })?;
    let normalized_start = normalized_sample_endpoint(raw_start_sample, sample_rate)
        .ok_or(NativeMasterError::InvalidTimeline { input })?;
    let normalized_end = normalized_sample_endpoint(raw_end_sample, sample_rate)
        .ok_or(NativeMasterError::InvalidTimeline { input })?;
    let duration = normalized_end
        .checked_sub(normalized_start)
        .and_then(|value| u64::try_from(value).ok())
        .ok_or(NativeMasterError::InvalidTimeline { input })?;
    if block.timing().presentation_timestamp().as_nanos() != normalized_start
        || block.timing().duration().as_nanos() != duration
    {
        return Err(NativeMasterError::InvalidTimeline { input });
    }
    Ok(())
}

pub(super) fn original_timestamp_samples(timing: MediaTiming, sample_rate: u32) -> Option<i128> {
    let original = timing.original_timestamp();
    let time_base = original.time_base();
    let numerator = i128::from(original.timestamp().ticks())
        .checked_mul(i128::from(time_base.numerator()))?
        .checked_mul(i128::from(sample_rate))?;
    let denominator = i128::from(time_base.denominator());
    (numerator % denominator == 0).then_some(numerator / denominator)
}

pub(in crate::native_media) fn normalized_sample_endpoint(
    sample: i128,
    sample_rate: u32,
) -> Option<i64> {
    sample
        .checked_mul(1_000_000_000)?
        .checked_div(i128::from(sample_rate))?
        .try_into()
        .ok()
}

pub(in crate::native_media) fn commit_audio_page(
    source: &mut NativeAudioSource,
    blocks: &[AudioBlock],
    page: ValidatedAudioPage,
) -> Result<(), NativeMasterError> {
    source
        .synchronizer
        .as_mut()
        .ok_or(NativeMasterError::InvalidFormat)?
        .push_batch(blocks)?;
    source.next_sample = page.next_sample;
    source.next_sequence = page.next_sequence;
    Ok(())
}

pub(super) fn validate_page_bounds(
    page: &ValidatedAudioPage,
    limits: NativeAudioLimits,
) -> Result<(), NativeMasterError> {
    if page.charge.blocks > usize::try_from(limits.max_blocks_per_page.get()).unwrap_or(usize::MAX)
        || page.charge.samples > limits.max_samples_per_page
        || page.charge.bytes > limits.max_retained_bytes
    {
        return Err(NativeMasterError::BoundsExceeded);
    }
    Ok(())
}

pub(super) fn validate_retained_bounds(
    charge: NativeAudioCharge,
    limits: NativeAudioLimits,
) -> Result<(), NativeMasterError> {
    if charge.blocks > limits.max_retained_blocks
        || charge.samples > limits.max_retained_samples
        || charge.bytes > limits.max_retained_bytes
    {
        return Err(NativeMasterError::BoundsExceeded);
    }
    Ok(())
}

pub(super) fn audio_sample_bytes(
    samples: usize,
    channels: usize,
) -> Result<usize, NativeMasterError> {
    samples
        .checked_mul(channels)
        .and_then(|value| value.checked_mul(size_of::<f32>()))
        .ok_or(NativeMasterError::BoundsExceeded)
}

pub(in crate::native_media) fn proportional_page_samples(
    count: NonZeroU32,
    limits: NativeAudioLimits,
) -> Result<usize, NativeMasterError> {
    limits
        .max_samples_per_page
        .checked_mul(count.get() as usize)
        .and_then(|samples| samples.checked_add(limits.max_blocks_per_page.get() as usize - 1))
        .map(|samples| samples / limits.max_blocks_per_page.get() as usize)
        .filter(|samples| *samples != 0)
        .ok_or(NativeMasterError::BoundsExceeded)
}

pub(super) fn observe_retained_peak(
    telemetry: &mut NativeAudioTelemetry,
    charge: NativeAudioCharge,
) {
    telemetry.peak_retained_blocks = telemetry.peak_retained_blocks.max(charge.blocks);
    telemetry.peak_retained_samples = telemetry.peak_retained_samples.max(charge.samples);
    telemetry.peak_retained_bytes = telemetry.peak_retained_bytes.max(charge.bytes);
}

pub(super) fn nonnegative_mapping_anchors(
    source: i64,
    master: i64,
) -> Result<(u64, u64), NativeMasterError> {
    let shift = -i128::from(source).min(i128::from(master)).min(0);
    Ok((
        u64::try_from(i128::from(source) + shift).map_err(|_| NativeMasterError::BoundsExceeded)?,
        u64::try_from(i128::from(master) + shift).map_err(|_| NativeMasterError::BoundsExceeded)?,
    ))
}

pub(super) fn cadence_sample_at_or_after(
    timestamp: i64,
    sample_rate: u32,
) -> Result<u64, NativeMasterError> {
    let timestamp = u128::try_from(timestamp).map_err(|_| NativeMasterError::BoundsExceeded)?;
    let sample = timestamp
        .checked_mul(u128::from(sample_rate))
        .and_then(|value| value.checked_add(999_999_999))
        .ok_or(NativeMasterError::BoundsExceeded)?
        / 1_000_000_000;
    u64::try_from(sample).map_err(|_| NativeMasterError::BoundsExceeded)
}

pub(super) fn cadence_sample_at_timestamp(
    origin: AudioCadenceOrigin,
    timestamp: i64,
    sample_rate: u32,
) -> Result<u64, NativeMasterError> {
    let origin_boundary = i128::from(origin.sample_index())
        .checked_mul(1_000_000_000)
        .ok_or(NativeMasterError::BoundsExceeded)?
        / i128::from(sample_rate);
    let absolute_position = i128::from(timestamp)
        .checked_sub(i128::from(origin.timestamp().as_nanos()))
        .and_then(|elapsed| elapsed.checked_add(origin_boundary))
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let numerator = absolute_position
        .checked_add(1)
        .and_then(|value| value.checked_mul(i128::from(sample_rate)))
        .and_then(|value| value.checked_sub(1))
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let sample = floor_div_i128(numerator, 1_000_000_000)?;
    u64::try_from(sample).map_err(|_| NativeMasterError::BoundsExceeded)
}

pub(super) fn cadence_timestamp_at_sample(
    origin: AudioCadenceOrigin,
    sample: u64,
    sample_rate: u32,
) -> Result<NormalizedTimestamp, NativeMasterError> {
    let origin_boundary =
        normalized_sample_endpoint(i128::from(origin.sample_index()), sample_rate)
            .ok_or(NativeMasterError::BoundsExceeded)?;
    let sample_boundary = normalized_sample_endpoint(i128::from(sample), sample_rate)
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let timestamp = origin
        .timestamp()
        .as_nanos()
        .checked_add(sample_boundary - origin_boundary)
        .ok_or(NativeMasterError::BoundsExceeded)?;
    Ok(NormalizedTimestamp::from_nanos(timestamp))
}

fn floor_div_i128(numerator: i128, denominator: i128) -> Result<i128, NativeMasterError> {
    if denominator <= 0 {
        return Err(NativeMasterError::BoundsExceeded);
    }
    let quotient = numerator / denominator;
    let remainder = numerator % denominator;
    if remainder < 0 {
        quotient
            .checked_sub(1)
            .ok_or(NativeMasterError::BoundsExceeded)
    } else {
        Ok(quotient)
    }
}

pub(in crate::native_media) fn absolute_frame_sample_span(
    frame: u64,
    sample_rate: u32,
    frame_rate: FrameRate,
) -> Result<(u64, u64), NativeMasterError> {
    let samples_per_frame_numerator =
        u128::from(sample_rate) * u128::from(frame_rate.denominator());
    let denominator = u128::from(frame_rate.numerator());
    let start = u128::from(frame)
        .checked_mul(samples_per_frame_numerator)
        .ok_or(NativeMasterError::BoundsExceeded)?
        / denominator;
    let end = u128::from(frame)
        .checked_add(1)
        .and_then(|value| value.checked_mul(samples_per_frame_numerator))
        .ok_or(NativeMasterError::BoundsExceeded)?
        / denominator;
    Ok((
        u64::try_from(start).map_err(|_| NativeMasterError::BoundsExceeded)?,
        u64::try_from(end).map_err(|_| NativeMasterError::BoundsExceeded)?,
    ))
}

/// Adds `source` planes into `target` with `gain`, ignoring any extra
/// channels or samples the source carries.
pub(super) fn add_audio_planes(
    target: &mut [Vec<f32>],
    source: &[Vec<f32>],
    samples: usize,
    gain: f32,
) {
    for (target, source) in target.iter_mut().zip(source) {
        let count = samples.min(source.len());
        for (target, source) in target[..count].iter_mut().zip(&source[..count]) {
            *target += source * gain;
        }
    }
}

/// Mixes one secondary-mix audio route into `target` at `gain`.
#[allow(clippy::cast_precision_loss)] // exact for the bank's transition bounds
pub(super) fn mix_audio_planes(
    target: &mut [Vec<f32>],
    audio: fm_switcher::MixAudio,
    gain: f32,
    history: &VecDeque<(u64, BTreeMap<fm_switcher::MixId, fm_switcher::MixAudio>)>,
    rendered: &BTreeMap<InputId, Vec<Vec<f32>>>,
    samples: usize,
    depth: usize,
) {
    if depth > MAX_MIX_AUDIO_HISTORY {
        return;
    }
    let denominator = audio.denominator.max(1);
    let numerator = audio.numerator.min(denominator);
    let primary_gain = gain * (denominator - numerator) as f32 / denominator as f32;
    let secondary_gain = gain * numerator as f32 / denominator as f32;
    mix_audio_source_planes(
        target,
        audio.primary,
        primary_gain,
        history,
        rendered,
        samples,
        depth,
    );
    if let Some(secondary) = audio.secondary {
        mix_audio_source_planes(
            target,
            secondary,
            secondary_gain,
            history,
            rendered,
            samples,
            depth,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn mix_audio_source_planes(
    target: &mut [Vec<f32>],
    source: fm_switcher::MixAudioSource,
    gain: f32,
    history: &VecDeque<(u64, BTreeMap<fm_switcher::MixId, fm_switcher::MixAudio>)>,
    rendered: &BTreeMap<InputId, Vec<Vec<f32>>>,
    samples: usize,
    depth: usize,
) {
    match source {
        fm_switcher::MixAudioSource::Input(input) => {
            if let Some(planes) = rendered.get(&input) {
                add_audio_planes(target, planes, samples, gain);
            }
        }
        fm_switcher::MixAudioSource::Silent => {}
        fm_switcher::MixAudioSource::Mix { mix, frame } => {
            let Some((_, routes)) = history
                .iter()
                .rev()
                .find(|(candidate, _)| *candidate == frame)
            else {
                return;
            };
            if let Some(audio) = routes.get(&mix) {
                mix_audio_planes(target, *audio, gain, history, rendered, samples, depth + 1);
            }
        }
    }
}

pub(in crate::native_media) fn output_audio_timing(
    frame: u64,
    start_sample: u64,
    end_sample: u64,
    sample_rate: u32,
    clock_domain: ClockDomainId,
) -> Result<MediaTiming, NativeMasterError> {
    let start_tick = i64::try_from(start_sample).map_err(|_| NativeMasterError::BoundsExceeded)?;
    let start_ns = normalized_sample_endpoint(i128::from(start_sample), sample_rate)
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let end_ns = normalized_sample_endpoint(i128::from(end_sample), sample_rate)
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let duration_ns = end_ns
        .checked_sub(start_ns)
        .and_then(|value| u64::try_from(value).ok())
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let time_base = TimeBase::new(1, sample_rate).map_err(|_| NativeMasterError::InvalidFormat)?;
    Ok(MediaTiming::new(
        OriginalTimestamp::new(MediaTimestamp::new(start_tick), time_base),
        NormalizedTimestamp::from_nanos(start_ns),
        NormalizedDuration::from_nanos(duration_ns)?,
        clock_domain,
        SequenceNumber::new(frame),
    )?)
}

pub(in crate::native_media) fn master_audio_interval(timing: MediaTiming) -> MasterAudioInterval {
    MasterAudioInterval::new(
        MappingClockDomainId::new(timing.clock_domain().get()),
        timing.presentation_timestamp(),
        timing.duration(),
    )
}

pub(super) fn stage_eos_padding_source(
    input: InputId,
    required_sample: u64,
    source: &NativeAudioSource,
    limits: NativeAudioLimits,
    spans: &mut Vec<AudioSilenceSpan>,
) -> Result<StagedAudioPadding, NativeMasterError> {
    let synchronizer = source
        .synchronizer
        .as_ref()
        .ok_or(NativeMasterError::InvalidFormat)?;
    let channels = synchronizer.channel_layout().channels().len();
    let span_start = spans.len();
    let mut next_sample = source.next_sample;
    let mut next_sequence = source.next_sequence;
    let mut charge = NativeAudioCharge::default();
    let max_span_samples = limits
        .max_samples_per_page
        .min(fm_audio::MAX_SAMPLES_PER_BLOCK);
    while next_sample <= required_sample {
        if spans.len() == spans.capacity() {
            return Err(NativeMasterError::BoundsExceeded);
        }
        let remaining = required_sample
            .checked_sub(next_sample)
            .and_then(|distance| distance.checked_add(1))
            .ok_or(NativeMasterError::BoundsExceeded)?;
        let samples = remaining
            .min(u64::try_from(max_span_samples).map_err(|_| NativeMasterError::BoundsExceeded)?);
        let samples = usize::try_from(samples).map_err(|_| NativeMasterError::BoundsExceeded)?;
        let samples = NonZeroUsize::new(samples).ok_or(NativeMasterError::BoundsExceeded)?;
        spans.push(eos_silence_span(
            source,
            next_sample,
            next_sequence,
            samples,
        )?);
        charge = charge
            .checked_add(NativeAudioCharge {
                blocks: 1,
                samples: samples.get(),
                bytes: audio_sample_bytes(samples.get(), channels)?,
            })
            .ok_or(NativeMasterError::BoundsExceeded)?;
        next_sample = next_sample
            .checked_add(
                u64::try_from(samples.get()).map_err(|_| NativeMasterError::BoundsExceeded)?,
            )
            .ok_or(NativeMasterError::BoundsExceeded)?;
        next_sequence = next_sequence
            .checked_add(1)
            .ok_or(NativeMasterError::BoundsExceeded)?;
    }
    let span_end = spans.len();
    synchronizer.preflight_push_silence_batch(&spans[span_start..span_end])?;
    Ok(StagedAudioPadding {
        input,
        span_start,
        span_end,
        page: ValidatedAudioPage {
            next_sample,
            next_sequence,
            charge,
        },
    })
}

fn eos_silence_span(
    source: &NativeAudioSource,
    start_sample: u64,
    sequence: u64,
    samples: NonZeroUsize,
) -> Result<AudioSilenceSpan, NativeMasterError> {
    let synchronizer = source
        .synchronizer
        .as_ref()
        .ok_or(NativeMasterError::InvalidFormat)?;
    let end_sample = start_sample
        .checked_add(u64::try_from(samples.get()).map_err(|_| NativeMasterError::BoundsExceeded)?)
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let origin = synchronizer.source_origin();
    let rate = synchronizer.source_rate();
    let origin_boundary =
        normalized_sample_endpoint(i128::from(origin.sample_index()), rate.hertz())
            .ok_or(NativeMasterError::BoundsExceeded)?;
    let start_boundary = normalized_sample_endpoint(i128::from(start_sample), rate.hertz())
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let end_boundary = normalized_sample_endpoint(i128::from(end_sample), rate.hertz())
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let start = origin
        .timestamp()
        .as_nanos()
        .checked_add(start_boundary - origin_boundary)
        .ok_or(NativeMasterError::BoundsExceeded)?;
    let duration = u64::try_from(end_boundary - start_boundary)
        .map_err(|_| NativeMasterError::BoundsExceeded)?;
    let timing = MediaTiming::new(
        OriginalTimestamp::new(
            MediaTimestamp::new(
                i64::try_from(start_sample).map_err(|_| NativeMasterError::BoundsExceeded)?,
            ),
            TimeBase::new(1, rate.hertz()).map_err(|_| NativeMasterError::InvalidFormat)?,
        ),
        NormalizedTimestamp::from_nanos(start),
        NormalizedDuration::from_nanos(duration)?,
        ClockDomainId::new(synchronizer.mapping().source_domain().get()),
        SequenceNumber::new(sequence),
    )?;
    Ok(AudioSilenceSpan::new(timing, samples))
}

/// Maps one pushed audio block (`planes` in layout `from`, `samples` long)
/// onto the Master layout `to` (IN-003, AU-003 matrices).
///
/// Layouts that are a catalogued layout in any channel order use its
/// standard matrix: an upmix duplicates (mono feeds every non-LFE channel),
/// a downmix follows ITU-R BS.775 through 7.1 -> 5.1 -> 2.0 -> 1.0 (5.1 to
/// stereo `L' = L + g C + g Ls`, `R' = R + g C + g Rs` with `g = 1/sqrt 2`
/// and the LFE discarded; stereo to mono `(L + R) / 2`). A mixed channel
/// is clamped to full scale, the headroom the nominal coefficients lack.
/// Other layouts feed equal labels at unity, or else channel `n` feeds
/// channel `n`; unfed channels are silent.
pub(super) fn map_pushed_audio(
    from: &fm_types::ChannelLayout,
    planes: &[Vec<f32>],
    to: &fm_types::ChannelLayout,
    samples: usize,
) -> Vec<Vec<f32>> {
    let gains = pushed_audio_gains(from, to);
    gains
        .iter()
        .map(|row| {
            let routes: Vec<(&[f32], f32)> = row
                .iter()
                .enumerate()
                .filter(|(_, gain)| **gain != 0.0)
                .filter_map(|(input, gain)| Some((planes.get(input)?.as_slice(), *gain)))
                .collect();
            match routes.as_slice() {
                [] => vec![0.0; samples],
                [(plane, gain)] if gain.to_bits() == 1.0_f32.to_bits() => {
                    let mut plane = plane.to_vec();
                    plane.resize(samples, 0.0);
                    plane
                }
                _ => (0..samples)
                    .map(|sample| {
                        routes
                            .iter()
                            .map(|(plane, gain)| plane.get(sample).copied().unwrap_or(0.0) * gain)
                            .sum::<f32>()
                            .clamp(-1.0, 1.0)
                    })
                    .collect(),
            }
        })
        .collect()
}

/// The `[output][input]` gains [`map_pushed_audio`] applies.
fn pushed_audio_gains(
    from: &fm_types::ChannelLayout,
    to: &fm_types::ChannelLayout,
) -> Vec<Vec<f32>> {
    let (inputs, outputs) = (from.channels().len(), to.channels().len());
    if let Some(gains) = standard_audio_gains(from, to) {
        return gains;
    }
    let mut gains = vec![vec![0.0; inputs]; outputs];
    let mut routed = false;
    for (output, label) in to.channels().iter().enumerate() {
        if let Some(input) = from
            .channels()
            .iter()
            .position(|candidate| candidate == label)
        {
            gains[output][input] = 1.0;
            routed = true;
        }
    }
    if !routed {
        for (output, row) in gains.iter_mut().enumerate() {
            let input = if inputs == 1 { 0 } else { output };
            if let Some(gain) = row.get_mut(input) {
                *gain = 1.0;
            }
        }
    }
    gains
}

/// The catalogued layout `layout` holds in some channel order, and where
/// each of the catalogue's channels sits in `layout`.
fn standard_audio_layout(
    layout: &fm_types::ChannelLayout,
) -> Option<(fm_audio::StandardLayout, Vec<usize>)> {
    let labels = fm_audio::MultichannelLayout::from_channel_layout(layout).ok()?;
    fm_audio::StandardLayout::ALL
        .into_iter()
        .find_map(|standard| {
            let catalogued = standard.layout();
            if catalogued.labels().len() != labels.labels().len() {
                return None;
            }
            let order = catalogued
                .labels()
                .iter()
                .map(|label| labels.index_of(*label))
                .collect::<Option<Vec<_>>>()?;
            Some((standard, order))
        })
}

/// [`pushed_audio_gains`] between catalogued layouts.
fn standard_audio_gains(
    from: &fm_types::ChannelLayout,
    to: &fm_types::ChannelLayout,
) -> Option<Vec<Vec<f32>>> {
    use fm_audio::{DownmixOptions, GainMatrix, StandardLayout};
    const DOWNMIX_CHAIN: [StandardLayout; 4] = [
        StandardLayout::SevenPointOne,
        StandardLayout::FivePointOne,
        StandardLayout::Stereo,
        StandardLayout::Mono,
    ];
    let (source, source_order) = standard_audio_layout(from)?;
    let (target, target_order) = standard_audio_layout(to)?;
    let dense = |matrix: &GainMatrix, from: StandardLayout, to: StandardLayout| {
        (0..to.channel_count())
            .map(|output| {
                (0..from.channel_count())
                    .map(|input| matrix.gain(input, output))
                    .collect::<Vec<f32>>()
            })
            .collect::<Vec<_>>()
    };
    // Gains between the catalogue orders of `source` and `target`.
    let catalogued = if source == target {
        dense(&GainMatrix::identity(source.layout()), source, target)
    } else if let Ok(upmix) = GainMatrix::upmix_duplicate(source, target) {
        dense(&upmix, source, target)
    } else {
        let start = DOWNMIX_CHAIN.iter().position(|layout| *layout == source)?;
        let end = DOWNMIX_CHAIN.iter().position(|layout| *layout == target)?;
        if start >= end {
            return None;
        }
        let mut gains = dense(&GainMatrix::identity(source.layout()), source, source);
        for step in start..end {
            let (from, to) = (DOWNMIX_CHAIN[step], DOWNMIX_CHAIN[step + 1]);
            let matrix = dense(
                &GainMatrix::downmix(from, to, DownmixOptions::default()).ok()?,
                from,
                to,
            );
            gains = matrix
                .iter()
                .map(|row| {
                    (0..source.channel_count())
                        .map(|input| {
                            row.iter()
                                .zip(&gains)
                                .map(|(gain, previous)| gain * previous[input])
                                .sum()
                        })
                        .collect()
                })
                .collect();
        }
        gains
    };
    let mut gains = vec![vec![0.0; from.channels().len()]; to.channels().len()];
    for (catalogued_output, output) in target_order.iter().enumerate() {
        for (catalogued_input, input) in source_order.iter().enumerate() {
            gains[*output][*input] = catalogued[catalogued_output][catalogued_input];
        }
    }
    Some(gains)
}

/// IN-003: pushed media-file audio maps onto the Master layout with the
/// standard downmix and upmix matrices (AU-003).
#[cfg(test)]
mod pushed_audio_mapping_tests {
    use fm_types::{Channel, ChannelLayout};

    use super::map_pushed_audio;

    const G: f32 = std::f32::consts::FRAC_1_SQRT_2;

    fn layout(channels: &[Channel]) -> ChannelLayout {
        ChannelLayout::new(channels.to_vec()).unwrap()
    }

    fn five_one() -> ChannelLayout {
        layout(&[
            Channel::Left,
            Channel::Right,
            Channel::Center,
            Channel::LowFrequency,
            Channel::LeftSurround,
            Channel::RightSurround,
        ])
    }

    fn close(actual: &[Vec<f32>], expected: &[&[f32]]) {
        assert_eq!(actual.len(), expected.len(), "{actual:?}");
        for (plane, wanted) in actual.iter().zip(expected) {
            assert_eq!(plane.len(), wanted.len(), "{actual:?}");
            for (value, wanted) in plane.iter().zip(*wanted) {
                assert!((value - wanted).abs() < 1e-6, "{actual:?} != {expected:?}");
            }
        }
    }

    #[test]
    fn five_one_downmixes_to_stereo_with_centre_and_surrounds() {
        // L R C LFE Ls Rs; the LFE is discarded (ITU-R BS.775).
        let planes = [0.2, 0.0, 0.4, 0.9, 0.1, 0.3].map(|value| vec![value]);
        let mapped = map_pushed_audio(&five_one(), &planes, &ChannelLayout::stereo(), 1);
        close(&mapped, &[&[0.2 + G * 0.4 + G * 0.1], &[G * 0.4 + G * 0.3]]);
    }

    #[test]
    fn a_reordered_five_one_downmixes_by_label() {
        let reordered = layout(&[
            Channel::Left,
            Channel::Right,
            Channel::LeftSurround,
            Channel::RightSurround,
            Channel::Center,
            Channel::LowFrequency,
        ]);
        let planes = [0.2, 0.0, 0.1, 0.3, 0.4, 0.9].map(|value| vec![value]);
        let mapped = map_pushed_audio(&reordered, &planes, &ChannelLayout::stereo(), 1);
        close(&mapped, &[&[0.2 + G * 0.4 + G * 0.1], &[G * 0.4 + G * 0.3]]);
    }

    #[test]
    fn a_downmix_is_clamped_to_full_scale() {
        let loud = [1.0, -1.0, 1.0, 0.0, 1.0, -1.0].map(|value| vec![value]);
        let mapped = map_pushed_audio(&five_one(), &loud, &ChannelLayout::stereo(), 1);
        close(&mapped, &[&[1.0], &[-1.0]]);
    }

    #[test]
    fn stereo_downmixes_to_mono_as_the_mean() {
        let planes = [vec![0.5, 1.0], vec![-0.1, 1.0]];
        let mapped = map_pushed_audio(
            &ChannelLayout::stereo(),
            &planes,
            &layout(&[Channel::Mono]),
            2,
        );
        close(&mapped, &[&[0.2, 1.0]]);
    }

    #[test]
    fn five_one_downmixes_to_mono_through_stereo() {
        let planes = [0.2, 0.0, 0.4, 0.9, 0.1, 0.3].map(|value| vec![value]);
        let mapped = map_pushed_audio(&five_one(), &planes, &layout(&[Channel::Mono]), 1);
        let left = 0.2 + G * 0.4 + G * 0.1;
        let right = G * 0.4 + G * 0.3;
        close(&mapped, &[&[0.5 * left + 0.5 * right]]);
    }

    #[test]
    fn mono_feeds_both_stereo_channels() {
        let planes = [vec![0.25, -0.5]];
        let mapped = map_pushed_audio(
            &layout(&[Channel::Mono]),
            &planes,
            &ChannelLayout::stereo(),
            2,
        );
        close(&mapped, &[&[0.25, -0.5], &[0.25, -0.5]]);
    }

    #[test]
    fn a_matching_layout_passes_through_and_unknown_layouts_map_by_index() {
        let planes = [vec![0.25], vec![-0.5]];
        let stereo = ChannelLayout::stereo();
        close(
            &map_pushed_audio(&stereo, &planes, &stereo, 1),
            &[&[0.25], &[-0.5]],
        );
        let discrete = layout(&[
            Channel::Discrete(fm_types::DiscreteChannel::new(1).unwrap()),
            Channel::Discrete(fm_types::DiscreteChannel::new(2).unwrap()),
        ]);
        close(
            &map_pushed_audio(&discrete, &planes, &stereo, 1),
            &[&[0.25], &[-0.5]],
        );
    }
}
