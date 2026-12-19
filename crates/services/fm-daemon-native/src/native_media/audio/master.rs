//! Native Master audio runtime: source preflight, mixing, meters, plugins, and
//! frame rendering.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroU32,
    sync::mpsc::{TryRecvError, TrySendError},
};

use fm_audio::{
    AudioCadenceOrigin, AudioSynchronizerLimits, AuxBusOutput, AuxMixMinusFeeds, ChannelMapping,
    ChannelMeter, ClockMappedAudioSynchronizer, InputState, LoudnessMeter,
    MAX_CHANNEL_MAPPING_CHANNELS, MasterMixer, MixerMeterSlices,
};
use fm_clock::{ClockDomainId as MappingClockDomainId, ClockMapping, ClockSnapshot, ClockTime};
use fm_codec_ffmpeg::{Adapter, DecodedAudioWindow, StreamKind, StreamSelector};
use fm_engine::FrameResult;
use fm_frame::{AudioBlock, ClockDomainId, MediaTiming, NormalizedTimestamp};
use fm_model::{InputAudioStripState, StingerAudioPolicy as ModelStingerAudioPolicy};
use fm_plugin_host_api::ReferenceRack;
use fm_sim::{CollectingAudioSink, OverflowPolicy, SinkTelemetry};
use fm_switcher::FadeToBlackFrame;
use fm_types::{AudioFormat, FrameRate, InputId, OutputId, SampleFormat};

use super::super::{NativeAudioRoute, NativeProjectPlan, NativeResolvedSource};
use super::mix::{
    apply_fade_to_black_audio, apply_strip_sends, legacy_project_output_planes,
    mix_project_audio_strips, native_audio_input_state, native_audio_mix_plan, native_aux_bus,
    native_group_state, native_input_delay, native_input_state, native_mixer_group,
    native_project_audio_mix_plan, native_solo_mode, planar_audio_submission, stinger_insert,
};
use super::source::{
    MAX_PUSHED_AUDIO_FRAMES, NativeAudioCharge, NativeAudioDecodeRequest, NativeAudioDecodeWorker,
    NativeAudioMeters, NativeAudioReservation, NativeAudioScratch, NativeAudioSource,
    NativeAudioTelemetry, PushedAudio, ValidatedAudioPage, ValidatedCompletedAudioPage,
    absolute_frame_sample_span, add_audio_planes, audio_sample_bytes, cadence_sample_at_or_after,
    cadence_sample_at_timestamp, cadence_timestamp_at_sample, commit_audio_page, map_pushed_audio,
    master_audio_interval, mix_audio_planes, nonnegative_mapping_anchors,
    normalized_sample_endpoint, observe_retained_peak, original_timestamp_samples,
    output_audio_timing, proportional_page_samples, stage_eos_padding_source,
    validate_audio_limits, validate_audio_page, validate_audio_window_contract,
    validate_initial_audio_page, validate_page_bounds, validate_retained_bounds,
};
use super::stinger::{
    NativeStingerAudioPlayback, NativeStingerAudioRuntime, stinger_audio_request,
};
use super::{
    AUDIO_REFILL_LOW_WATERMARK, LIVE_INPUT_GAIN_RAMP_SAMPLES, MAX_NATIVE_AUDIO_STRIPS,
    NativeAudioLimits, NativeMasterError, partition_native_audio_limits,
};

/// The Master bus plugin stage for [`MasterMixer`] (AU-006).
#[derive(Clone, Debug)]
struct NativeMasterPluginStage(ReferenceRack);

impl fm_audio::MasterPluginStage for NativeMasterPluginStage {
    fn process(&mut self, planes: &mut [Vec<f32>], samples: usize) {
        self.0.process(planes, samples);
    }

    fn clone_stage(&self) -> Box<dyn fm_audio::MasterPluginStage> {
        Box::new(self.clone())
    }
}

/// Independent bounded CPU audio playback and Master mixing runtime.
///
/// It is intentionally separate from [`NativeSourceRegistry`]. Decoder work is
/// confined to its worker; [`Self::render_frame`] only coalesces retained data,
/// mixes one authoritative primary, and writes the bounded fake sink.
pub struct NativeMasterRuntime {
    pub(in crate::native_media) format: AudioFormat,
    pub(in crate::native_media) frame_rate: FrameRate,
    pub(in crate::native_media) clock_domain: ClockDomainId,
    pub(in crate::native_media) expected_next_frame: u64,
    pub(in crate::native_media) cadence_origin_frame: u64,
    pub(in crate::native_media) ready_frame: Option<(u64, u64, u64)>,
    pub(in crate::native_media) mixer: MasterMixer,
    pub(in crate::native_media) pending_mixer: MasterMixer,
    pub(in crate::native_media) sink: CollectingAudioSink,
    pub(in crate::native_media) sources: BTreeMap<InputId, NativeAudioSource>,
    worker: NativeAudioDecodeWorker,
    pub(in crate::native_media) limits: NativeAudioLimits,
    pub(in crate::native_media) scratch: NativeAudioScratch,
    audio_telemetry: NativeAudioTelemetry,
    pub(in crate::native_media) stinger_audio: Option<NativeStingerAudioPlayback>,
    pub(in crate::native_media) collect_output: bool,
    failed: bool,
    /// Every strip's prepared plugin chain (AU-006); a strip without one is
    /// absent.
    plugin_racks: BTreeMap<InputId, ReferenceRack>,
    /// The last rendered block before Fade to Black, kept only while Fade
    /// to Black is fading and some output is excluded from it (SW-004).
    live_audio: Option<AudioBlock>,
    /// Inputs whose audio is silenced while their picture is frozen
    /// (SW-016); their strip state and delay line are untouched.
    frozen_inputs: BTreeSet<InputId>,
    /// This frame's mix for every output fading over its own duration on a
    /// different trajectory (SW-004).
    override_audio: Vec<(OutputId, AudioBlock)>,
    /// This frame's audio for each logical output whose map names an input or
    /// a secondary mix (SW-012/IN-023). Master and bus maps keep the capture
    /// path's existing blocks.
    logical_output_audio: Vec<(OutputId, AudioBlock)>,
    /// The last [`MAX_MIX_AUDIO_HISTORY`] bank frames' audio routes, so a
    /// nested mix read resolves the frame it names.
    mix_audio_history: VecDeque<(u64, BTreeMap<fm_switcher::MixId, fm_switcher::MixAudio>)>,
}

/// How many bank frames of secondary-mix audio routes the renderer retains.
///
/// A nested mix read names an older frame; a chain of at most fifteen mixes
/// can accumulate that many frames of delay.
pub(super) const MAX_MIX_AUDIO_HISTORY: usize = 16;

impl NativeMasterRuntime {
    /// Probes local videos, decodes one bounded initial audio page where an
    /// audio stream exists, and configures all other sources as silence.
    ///
    /// # Errors
    ///
    /// Returns a path-free format, bound, probe, decode, timeline, mixer, sink,
    /// or worker setup failure.
    #[allow(clippy::too_many_lines)]
    pub fn preflight_local_blocking(
        adapter: Option<&Adapter>,
        resolved: &[NativeResolvedSource],
        format: AudioFormat,
        frame_rate: FrameRate,
        clock_domain: ClockDomainId,
        expected_next_frame: u64,
        limits: NativeAudioLimits,
    ) -> Result<Self, NativeMasterError> {
        Self::preflight_local_blocking_with_decoder_retention(
            adapter,
            resolved,
            format,
            frame_rate,
            clock_domain,
            expected_next_frame,
            limits,
            false,
        )
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    pub(super) fn preflight_local_blocking_with_decoder_retention(
        adapter: Option<&Adapter>,
        resolved: &[NativeResolvedSource],
        format: AudioFormat,
        frame_rate: FrameRate,
        clock_domain: ClockDomainId,
        expected_next_frame: u64,
        limits: NativeAudioLimits,
        retain_eos_decoders: bool,
    ) -> Result<Self, NativeMasterError> {
        if format.sample_format != SampleFormat::F32 {
            return Err(NativeMasterError::InvalidFormat);
        }
        fm_audio::FrameSampleAllocator::new(format.sample_rate, frame_rate)?;
        let mut mixer = MasterMixer::new(format.clone())?;
        let mut sources = BTreeMap::new();
        let mut decoders = BTreeMap::new();
        let mut retained = NativeAudioCharge::default();
        let mut audio_telemetry = NativeAudioTelemetry::default();
        let source_slots = resolved.len().max(1);
        let output_samples = u128::from(format.sample_rate.hertz())
            .checked_mul(u128::from(frame_rate.denominator()))
            .ok_or(NativeMasterError::BoundsExceeded)?
            .div_ceil(u128::from(frame_rate.numerator()));
        let output_samples =
            usize::try_from(output_samples).map_err(|_| NativeMasterError::BoundsExceeded)?;
        validate_audio_limits(limits, format.channels.channels().len())?;
        let scratch_plane_sets = source_slots
            .checked_add(1)
            .ok_or(NativeMasterError::BoundsExceeded)?;
        let scratch_samples = output_samples
            .checked_mul(scratch_plane_sets)
            .ok_or(NativeMasterError::BoundsExceeded)?;
        let scratch_source_channels = source_slots
            .checked_mul(MAX_CHANNEL_MAPPING_CHANNELS)
            .ok_or(NativeMasterError::BoundsExceeded)?;
        let scratch_channels = scratch_source_channels
            .checked_add(format.channels.channels().len())
            .ok_or(NativeMasterError::BoundsExceeded)?;
        let scratch_bytes = audio_sample_bytes(output_samples, scratch_channels)?;
        let source_sample_capacity = limits
            .max_retained_samples
            .checked_sub(scratch_samples)
            .map(|samples| samples / source_slots)
            .filter(|samples| *samples != 0)
            .ok_or(NativeMasterError::InvalidLimits)?;
        let source_byte_capacity = limits
            .max_retained_bytes
            .checked_sub(scratch_bytes)
            .map(|bytes| bytes / source_slots)
            .filter(|bytes| *bytes != 0)
            .ok_or(NativeMasterError::InvalidLimits)?;
        let (master_start_sample, _) = absolute_frame_sample_span(
            expected_next_frame,
            format.sample_rate.hertz(),
            frame_rate,
        )?;
        let master_start_timestamp =
            normalized_sample_endpoint(i128::from(master_start_sample), format.sample_rate.hertz())
                .ok_or(NativeMasterError::BoundsExceeded)?;
        let mapping_domain = MappingClockDomainId::new(clock_domain.get());

        for source in resolved {
            let input = source.input();
            let NativeResolvedSource::LocalVideo { path, .. } = source else {
                mixer.add_input(
                    input,
                    format.clone(),
                    ChannelMapping::identity(format.channels.clone())?,
                    InputState {
                        follow_video: true,
                        ..InputState::default()
                    },
                )?;
                sources.insert(input, NativeAudioSource::silence());
                continue;
            };
            let adapter = adapter.ok_or(NativeMasterError::InvalidFormat)?;
            let probe = adapter
                .probe_local(path)
                .map_err(|error| NativeMasterError::Ffmpeg { input, error })?;
            if !probe
                .streams
                .iter()
                .any(|stream| matches!(stream.kind, StreamKind::Audio))
            {
                mixer.add_input(
                    input,
                    format.clone(),
                    ChannelMapping::identity(format.channels.clone())?,
                    InputState {
                        follow_video: true,
                        ..InputState::default()
                    },
                )?;
                sources.insert(input, NativeAudioSource::silence());
                continue;
            }
            let selected = probe
                .select_audio(StreamSelector::Best)
                .map_err(|error| NativeMasterError::Ffmpeg { input, error })?;
            if selected.channels != u32::try_from(format.channels.channels().len()).ok() {
                return Err(NativeMasterError::InvalidFormat);
            }
            let mut decoder = adapter
                .open_local_audio(path, clock_domain, StreamSelector::Best)
                .map_err(|error| NativeMasterError::Ffmpeg { input, error })?;
            let first_page_bytes = audio_sample_bytes(
                limits.max_samples_per_page,
                format.channels.channels().len(),
            )?;
            let first_window = decoder
                .decode_up_to_bounded(
                    NonZeroU32::MIN,
                    limits.max_samples_per_page,
                    first_page_bytes,
                )
                .map_err(|error| NativeMasterError::Ffmpeg { input, error })?;
            validate_audio_window_contract(input, &first_window, NonZeroU32::MIN)?;
            let Some(first_audio) = first_window.blocks.first() else {
                if !first_window.end_of_stream {
                    return Err(NativeMasterError::DecodeContract { input });
                }
                mixer.add_input(
                    input,
                    format.clone(),
                    ChannelMapping::identity(format.channels.clone())?,
                    InputState {
                        follow_video: true,
                        ..InputState::default()
                    },
                )?;
                sources.insert(input, NativeAudioSource::silence());
                continue;
            };
            let mut video_decoder = adapter
                .open_local_video(path, clock_domain, StreamSelector::Best)
                .map_err(|error| NativeMasterError::Ffmpeg { input, error })?;
            let first_video = video_decoder
                .decode_up_to(NonZeroU32::MIN)
                .map_err(|error| NativeMasterError::Ffmpeg { input, error })?;
            let first_video_pts = first_video
                .frames
                .first()
                .map(|frame| frame.timing().presentation_timestamp().as_nanos())
                .ok_or(NativeMasterError::InvalidTimeline { input })?;
            if first_audio.timing().clock_domain() != clock_domain {
                return Err(NativeMasterError::InvalidTimeline { input });
            }
            let media_audio_origin_timestamp = first_audio.timing().presentation_timestamp();
            let source_rate = first_audio.sample_rate();
            let media_audio_phase =
                original_timestamp_samples(first_audio.timing(), source_rate.hertz())
                    .and_then(|sample| {
                        u64::try_from(sample.rem_euclid(i128::from(source_rate.hertz()))).ok()
                    })
                    .ok_or(NativeMasterError::InvalidTimeline { input })?;
            let media_audio_origin =
                AudioCadenceOrigin::new(media_audio_origin_timestamp, media_audio_phase);
            let source_layout = first_audio.channel_layout().clone();
            let audio_offset = media_audio_origin_timestamp
                .as_nanos()
                .checked_sub(first_video_pts)
                .ok_or(NativeMasterError::InvalidTimeline { input })?;
            let audio_start_master_sample = if audio_offset <= 0 {
                0
            } else {
                cadence_sample_at_or_after(audio_offset, format.sample_rate.hertz())?
            };
            if audio_start_master_sample > limits.max_leading_silence_samples {
                return Err(NativeMasterError::BoundsExceeded);
            }
            let target_source_timestamp = first_video_pts
                .checked_add(master_start_timestamp)
                .ok_or(NativeMasterError::InvalidTimeline { input })?
                .max(media_audio_origin_timestamp.as_nanos());
            let target_source_sample = cadence_sample_at_timestamp(
                media_audio_origin,
                target_source_timestamp,
                source_rate.hertz(),
            )?;
            let target_ordinal = target_source_sample
                .checked_sub(media_audio_phase)
                .and_then(|sample| usize::try_from(sample).ok())
                .ok_or(NativeMasterError::InvalidTimeline { input })?;
            let first_samples = first_audio.sample_count();
            let mut positioned_end_of_stream = first_window.end_of_stream;
            let mut positioned_next_sequence = first_audio
                .timing()
                .sequence()
                .get()
                .checked_add(1)
                .ok_or(NativeMasterError::InvalidTimeline { input })?;
            let window = if target_ordinal < first_samples {
                first_window
            } else {
                let position = decoder
                    .skip_complete_blocks_to_sample_bounded(
                        target_ordinal,
                        limits.max_position_blocks,
                    )
                    .map_err(|error| NativeMasterError::Ffmpeg { input, error })?;
                audio_telemetry.positioned_blocks = audio_telemetry
                    .positioned_blocks
                    .saturating_add(u64::try_from(position.skipped_blocks).unwrap_or(u64::MAX));
                audio_telemetry.positioned_samples = audio_telemetry
                    .positioned_samples
                    .saturating_add(u64::try_from(position.skipped_samples).unwrap_or(u64::MAX));
                positioned_end_of_stream = position.end_of_stream;
                positioned_next_sequence = u64::try_from(position.next_block)
                    .map_err(|_| NativeMasterError::InvalidTimeline { input })?;
                if position.end_of_stream {
                    DecodedAudioWindow {
                        blocks: Vec::new(),
                        end_of_stream: true,
                    }
                } else {
                    let page = decoder
                        .decode_up_to_bounded(
                            limits.max_blocks_per_page,
                            limits.max_samples_per_page,
                            first_page_bytes,
                        )
                        .map_err(|error| NativeMasterError::Ffmpeg { input, error })?;
                    validate_audio_window_contract(input, &page, limits.max_blocks_per_page)?;
                    page
                }
            };
            let sync_master_sample = master_start_sample.max(audio_start_master_sample);
            let sync_master_timestamp = normalized_sample_endpoint(
                i128::from(sync_master_sample),
                format.sample_rate.hertz(),
            )
            .ok_or(NativeMasterError::BoundsExceeded)?;
            let (source_anchor, master_anchor) = nonnegative_mapping_anchors(first_video_pts, 0)?;
            let mapping = ClockMapping::new(
                ClockSnapshot::new(mapping_domain, ClockTime::from_nanos(source_anchor)),
                ClockSnapshot::new(mapping_domain, ClockTime::from_nanos(master_anchor)),
                0,
            )
            .map_err(|_| NativeMasterError::InvalidTimeline { input })?;
            let synchronizer_limits = AudioSynchronizerLimits::new(
                usize::try_from(limits.max_blocks_per_source.get()).unwrap_or(usize::MAX),
                source_sample_capacity,
                source_byte_capacity,
                output_samples,
            )?;
            let sync_source_origin = if let Some(block) = window.blocks.first() {
                AudioCadenceOrigin::new(
                    block.timing().presentation_timestamp(),
                    cadence_sample_at_timestamp(
                        media_audio_origin,
                        block.timing().presentation_timestamp().as_nanos(),
                        source_rate.hertz(),
                    )?,
                )
            } else {
                AudioCadenceOrigin::new(
                    cadence_timestamp_at_sample(
                        media_audio_origin,
                        target_source_sample,
                        source_rate.hertz(),
                    )?,
                    target_source_sample,
                )
            };
            let mut synchronizer = ClockMappedAudioSynchronizer::new(
                source_rate,
                format.sample_rate,
                source_layout.clone(),
                mapping,
                sync_source_origin,
                AudioCadenceOrigin::new(
                    NormalizedTimestamp::from_nanos(sync_master_timestamp),
                    sync_master_sample,
                ),
                synchronizer_limits,
            )?;
            synchronizer.preflight_push_batch(&window.blocks)?;
            synchronizer.push_batch(&window.blocks)?;
            let page = if window.blocks.is_empty() {
                ValidatedAudioPage {
                    next_sample: synchronizer.source_origin().sample_index(),
                    next_sequence: positioned_next_sequence,
                    charge: NativeAudioCharge::default(),
                }
            } else {
                validate_initial_audio_page(
                    input,
                    &window.blocks,
                    media_audio_origin,
                    synchronizer.source_origin().sample_index(),
                    clock_domain,
                )?
            };
            validate_page_bounds(&page, limits)?;
            retained = retained
                .checked_add(page.charge)
                .ok_or(NativeMasterError::BoundsExceeded)?;
            validate_retained_bounds(retained, limits)?;
            let mixer_format = AudioFormat {
                sample_rate: format.sample_rate,
                sample_format: SampleFormat::F32,
                channels: source_layout.clone(),
            };
            mixer.add_input(
                input,
                mixer_format,
                ChannelMapping::matching(source_layout.clone(), format.channels.clone())?,
                InputState {
                    follow_video: true,
                    ..InputState::default()
                },
            )?;
            sources.insert(
                input,
                NativeAudioSource::decoded(
                    synchronizer,
                    media_audio_origin,
                    page,
                    audio_start_master_sample,
                    window.end_of_stream || positioned_end_of_stream,
                    target_ordinal,
                    window
                        .blocks
                        .first()
                        .map_or(positioned_next_sequence, |block| {
                            block.timing().sequence().get()
                        }),
                ),
            );
            if retain_eos_decoders || !window.end_of_stream {
                decoders.insert(input, decoder);
            }
        }

        let worker = NativeAudioDecodeWorker::spawn(decoders)?;
        let sink = CollectingAudioSink::new(limits.sink_blocks, OverflowPolicy::DropOldest)?;
        observe_retained_peak(&mut audio_telemetry, retained);
        // Strip and Master DSP chains process a whole frame's samples
        // without allocating (AU-005).
        mixer.set_dsp_block_capacity(output_samples);
        let pending_mixer = mixer.clone();
        let scratch = NativeAudioScratch::new(
            format.channels.channels().len(),
            output_samples,
            &sources,
            limits.max_retained_blocks,
        );
        Ok(Self {
            format,
            frame_rate,
            clock_domain,
            expected_next_frame,
            cadence_origin_frame: 0,
            ready_frame: None,
            mixer,
            pending_mixer,
            sink,
            sources,
            worker,
            limits,
            scratch,
            audio_telemetry,
            stinger_audio: None,
            plugin_racks: BTreeMap::new(),
            collect_output: true,
            failed: false,
            live_audio: None,
            override_audio: Vec::new(),
            logical_output_audio: Vec::new(),
            mix_audio_history: VecDeque::new(),
            frozen_inputs: BTreeSet::new(),
        })
    }

    /// Preflights physical leaf audio and registers plan-routed explicit
    /// silence without opening scene inputs as media sources.
    ///
    /// # Errors
    ///
    /// Returns the same bounded setup failures as [`Self::preflight_local_blocking`].
    #[allow(clippy::too_many_arguments)]
    pub fn preflight_project_local_blocking(
        adapter: Option<&Adapter>,
        resolved: &[NativeResolvedSource],
        project: &NativeProjectPlan,
        format: &AudioFormat,
        frame_rate: FrameRate,
        clock_domain: ClockDomainId,
        expected_next_frame: u64,
        limits: NativeAudioLimits,
    ) -> Result<Self, NativeMasterError> {
        if project.audio_routes().len() > MAX_NATIVE_AUDIO_STRIPS {
            return Err(NativeMasterError::BoundsExceeded);
        }
        // Native sessions reserve a fixed half of the aggregate retained
        // budget for hot-added Stinger audio. This keeps a later slot mutation
        // from rebuilding or shrinking the ordinary show timeline.
        let (ordinary_limits, _) = partition_native_audio_limits(limits, true)?;
        let mut runtime = Self::preflight_local_blocking(
            adapter,
            resolved,
            format.clone(),
            frame_rate,
            clock_domain,
            expected_next_frame,
            ordinary_limits,
        )?;
        runtime.realize_project_audio(project)?;
        runtime.stinger_audio = NativeStingerAudioRuntime::preflight_project_local_blocking(
            adapter,
            resolved,
            project,
            format,
            frame_rate,
            clock_domain,
            limits,
        )?
        .playback;
        Ok(runtime)
    }

    /// Replaces only clip-local Stinger audio ownership. Ordinary source
    /// cursors, synchronizers, strip delay, mixer state, and sink ownership are
    /// untouched.
    #[must_use]
    pub fn replace_stinger_audio(
        &mut self,
        replacement: NativeStingerAudioRuntime,
    ) -> NativeStingerAudioRuntime {
        NativeStingerAudioRuntime {
            playback: core::mem::replace(&mut self.stinger_audio, replacement.playback),
        }
    }

    pub(in crate::native_media) fn realize_project_audio(
        &mut self,
        project: &NativeProjectPlan,
    ) -> Result<(), NativeMasterError> {
        self.apply_project_audio_strips(project)?;
        let map = ChannelMapping::identity(self.format.channels.clone())?;
        for input in project.audio_strips().keys().copied() {
            if self.mixer.input_state(input).is_some() {
                continue;
            }
            let state = native_input_state(project, input)?;
            match project
                .audio_route(input)
                .ok_or(NativeMasterError::MissingAudioRoute { input })?
            {
                NativeAudioRoute::Leaf(source) => {
                    self.mixer.add_input_alias(input, source, state)?;
                    self.pending_mixer.add_input_alias(input, source, state)?;
                }
                NativeAudioRoute::Silence => {
                    self.mixer
                        .add_input(input, self.format.clone(), map.clone(), state)?;
                    self.pending_mixer
                        .add_input(input, self.format.clone(), map.clone(), state)?;
                    self.sources.insert(input, NativeAudioSource::silence());
                }
            }
            let delay = native_input_delay(project, input)?;
            self.mixer
                .set_input_delay(input, delay)
                .map_err(|_| NativeMasterError::BoundsExceeded)?;
            self.pending_mixer
                .set_input_delay(input, delay)
                .map_err(|_| NativeMasterError::BoundsExceeded)?;
        }
        let mut mixer = self.mixer.clone();
        let mut pending_mixer = self.pending_mixer.clone();
        project.apply_audio_dsp(&mut mixer, true)?;
        project.apply_audio_dsp(&mut pending_mixer, true)?;
        self.mixer = mixer;
        self.pending_mixer = pending_mixer;
        let channels = self.format.channels.channels().len();
        self.scratch.meter_inputs.clear();
        self.scratch
            .meter_inputs
            .extend(project.audio_strips().keys().copied());
        self.scratch.input_meters.resize(
            self.scratch
                .meter_inputs
                .len()
                .checked_mul(channels)
                .ok_or(NativeMasterError::BoundsExceeded)?,
            ChannelMeter::default(),
        );
        let dynamics = self.scratch.meter_inputs.len() + 1;
        if self.scratch.dynamics.capacity() < dynamics {
            self.scratch
                .dynamics
                .reserve(dynamics - self.scratch.dynamics.len());
        }
        let source_count = self.sources.len();
        if self.scratch.plans.capacity() < source_count {
            self.scratch.plans.reserve(source_count);
            self.scratch.uncovered.reserve(source_count);
            self.scratch.padding_requests.reserve(source_count);
            self.scratch.padding_sources.reserve(source_count);
            self.scratch.completed.reserve(source_count);
            self.scratch.validated.reserve(source_count);
            self.scratch.inputs.reserve(source_count);
        }
        Ok(())
    }

    /// Turns silent input `input` into a pushed source: from now on each
    /// realized frame mixes the audio [`Self::push_frame_audio`] handed it
    /// for exactly that frame, or silence when none arrived.
    ///
    /// # Errors
    ///
    /// Returns [`NativeMasterError::DecodeContract`] for an input that is
    /// not a silent source of this Master.
    pub fn attach_pushed_audio(&mut self, input: InputId) -> Result<(), NativeMasterError> {
        let channels = self.format.channels.channels().len();
        let capacity = self.scratch.mix.first().map_or(0, Vec::len);
        let source = self
            .sources
            .get_mut(&input)
            .ok_or(NativeMasterError::DecodeContract { input })?;
        if !source.explicit_silence || source.synchronizer.is_some() {
            return Err(NativeMasterError::DecodeContract { input });
        }
        source.explicit_silence = false;
        source.pushed = Some(PushedAudio::default());
        self.scratch
            .rendered
            .insert(input, vec![vec![0.0; capacity]; channels]);
        Ok(())
    }

    /// Follows a live input catalogue change (IN-026): `project` is the
    /// plan compiled for the changed catalogue. Every strip it no longer has
    /// leaves both mixers with its source, every input in `replaced` (a new
    /// source under the same id) is set up afresh, and every new leaf input
    /// starts as a silent source whose strip takes the plan's controls.
    /// Inputs in `pushed` then become pushed sources
    /// ([`Self::attach_pushed_audio`]).
    ///
    /// Ordinary decoded sources, their cursors and synchronizers, the mixer
    /// ramps of unchanged strips, and Stinger audio are untouched. The
    /// change is staged on clones of both mixers, so a failure leaves the
    /// mixers as they were.
    ///
    /// # Errors
    ///
    /// Returns a bound, route, or mixer failure.
    pub fn follow_catalogue(
        &mut self,
        project: &NativeProjectPlan,
        replaced: &BTreeSet<InputId>,
        pushed: &[InputId],
    ) -> Result<(), NativeMasterError> {
        if project.audio_routes().len() > MAX_NATIVE_AUDIO_STRIPS {
            return Err(NativeMasterError::BoundsExceeded);
        }
        let mut mixer = self.mixer.clone();
        let mut pending_mixer = self.pending_mixer.clone();
        let mut retired = Vec::new();
        for (&input, source) in &self.sources {
            if !project.audio_strips().contains_key(&input) || replaced.contains(&input) {
                if source.synchronizer.is_some() || source.in_flight.is_some() {
                    return Err(NativeMasterError::DecodeContract { input });
                }
                retired.push(input);
            }
        }
        let aliases = project
            .audio_strips()
            .keys()
            .copied()
            .filter(|input| mixer.input_state(*input).is_some())
            .filter(|input| !self.sources.contains_key(input))
            .filter(|input| {
                replaced.contains(input)
                    || !matches!(
                        project.audio_route(*input),
                        Some(NativeAudioRoute::Leaf(source)) if !retired.contains(&source)
                    )
            })
            .collect::<Vec<_>>();
        // Strips whose input left (or whose source changed) and every
        // alias of a retired source leave the mixer before anything is
        // added back.
        let retiring = |input: &InputId| {
            !project.audio_strips().contains_key(input)
                || retired.contains(input)
                || aliases.contains(input)
        };
        let configured = self
            .scratch
            .meter_inputs
            .iter()
            .copied()
            .chain(retired.iter().copied())
            .chain(aliases.iter().copied())
            .collect::<BTreeSet<_>>();
        for input in configured.into_iter().filter(retiring) {
            if mixer.input_state(input).is_some() {
                mixer.remove_input(input)?;
            }
            if pending_mixer.input_state(input).is_some() {
                pending_mixer.remove_input(input)?;
            }
        }
        let map = ChannelMapping::identity(self.format.channels.clone())?;
        let mut added = Vec::new();
        for (&input, route) in project.audio_routes() {
            if *route != NativeAudioRoute::Leaf(input) || mixer.input_state(input).is_some() {
                continue;
            }
            let state = native_input_state(project, input)?;
            mixer.add_input(input, self.format.clone(), map.clone(), state)?;
            pending_mixer.add_input(input, self.format.clone(), map.clone(), state)?;
            added.push(input);
        }
        self.mixer = mixer;
        self.pending_mixer = pending_mixer;
        for input in &retired {
            self.sources.remove(input);
            self.scratch.rendered.remove(input);
        }
        for input in added {
            self.sources.insert(input, NativeAudioSource::silence());
        }
        self.realize_project_audio(project)?;
        for &input in pushed {
            self.attach_pushed_audio(input)?;
        }
        Ok(())
    }

    /// Hands pushed source `input` its audio for engine frame `frame`.
    ///
    /// The block's channels map onto the Master layout by
    /// [`map_pushed_audio`] (standard upmix and downmix matrices, clamped);
    /// rendering resamples linearly to the frame's Master
    /// sample count when the block's differs. Only the newest
    /// [`MAX_PUSHED_AUDIO_FRAMES`] frames are kept.
    ///
    /// # Errors
    ///
    /// Returns [`NativeMasterError::DecodeContract`] for an input that is
    /// not a pushed source.
    pub fn push_frame_audio(
        &mut self,
        input: InputId,
        frame: u64,
        block: &AudioBlock,
    ) -> Result<(), NativeMasterError> {
        let pushed = self
            .sources
            .get_mut(&input)
            .and_then(|source| source.pushed.as_mut())
            .ok_or(NativeMasterError::DecodeContract { input })?;
        let mapped = map_pushed_audio(
            block.channel_layout(),
            block.planes(),
            &self.format.channels,
            block.sample_count(),
        );
        pushed.frames.insert(frame, mapped);
        while pushed.frames.len() > MAX_PUSHED_AUDIO_FRAMES {
            pushed.frames.pop_first();
        }
        Ok(())
    }

    /// Takes the latest completed native Master meter interval.
    pub fn take_audio_meters(&mut self) -> Option<NativeAudioMeters<'_>> {
        let (frame, start_sample, end_sample) = self.scratch.meter_frame.take()?;
        self.scratch.dynamics.clear();
        let running = |reading: fm_audio::DspDynamicsReading| {
            (reading.gate_db.is_some()
                || reading.expander_db.is_some()
                || reading.compressor_db.is_some()
                || reading.limiter_db.is_some())
            .then_some(reading)
        };
        if let Some(reading) = self.mixer.master_dynamics().and_then(running) {
            self.scratch.dynamics.push((None, reading));
        }
        for &input in &self.scratch.meter_inputs {
            if let Some(reading) = self.mixer.input_dynamics(input).and_then(running) {
                self.scratch.dynamics.push((Some(input), reading));
            }
        }
        self.scratch.loudness.clear();
        if let Some(meter) = &mut self.scratch.master_loudness {
            self.scratch.loudness.push((None, meter.take_reading()));
        }
        for (&input, meter) in self
            .scratch
            .loudness_inputs
            .iter()
            .zip(&mut self.scratch.input_loudness)
        {
            self.scratch
                .loudness
                .push((Some(input), meter.take_reading()));
        }
        Some(NativeAudioMeters {
            frame,
            start_sample,
            end_sample,
            channels: self.format.channels.channels().len(),
            master: &self.scratch.master_meters,
            inputs: &self.scratch.meter_inputs,
            input_meters: &self.scratch.input_meters,
            monitor: &self.scratch.monitor_meters,
            monitor_solo: self.scratch.monitor_solo,
            monitor_planes: &self.scratch.monitor,
            sample_rate: self.format.sample_rate.hertz(),
            dynamics: &self.scratch.dynamics,
            loudness: &self.scratch.loudness,
            aux: &self.scratch.aux_meters,
            aux_planes: &self.scratch.aux,
        })
    }

    /// Keeps one loudness meter per metered strip, carrying each strip's
    /// measurement across a change of the strip set; allocates only when
    /// the set changes (AU-005).
    fn sync_loudness_meters(&mut self) -> Result<(), NativeMasterError> {
        let scratch = &mut self.scratch;
        if scratch.master_loudness.is_none() {
            scratch.master_loudness = Some(
                LoudnessMeter::new(self.format.sample_rate.hertz(), &self.format.channels)
                    .map_err(|_| NativeMasterError::InvalidFormat)?,
            );
        }
        if scratch.loudness_inputs == scratch.meter_inputs
            && scratch.input_loudness.len() == scratch.meter_inputs.len()
        {
            return Ok(());
        }
        let mut previous: BTreeMap<InputId, LoudnessMeter> = scratch
            .loudness_inputs
            .drain(..)
            .zip(scratch.input_loudness.drain(..))
            .collect();
        for &input in &scratch.meter_inputs {
            let meter = match previous.remove(&input) {
                Some(meter) => meter,
                None => LoudnessMeter::new(self.format.sample_rate.hertz(), &self.format.channels)
                    .map_err(|_| NativeMasterError::InvalidFormat)?,
            };
            scratch.input_loudness.push(meter);
            scratch.loudness_inputs.push(input);
        }
        let entries = scratch.meter_inputs.len() + 1;
        if scratch.loudness.capacity() < entries {
            scratch.loudness.reserve(entries - scratch.loudness.len());
        }
        Ok(())
    }

    /// The operator reset (AU-005): restarts the integrated loudness,
    /// loudness range, and maximum true peak of Master (`None`) or one
    /// strip, leaving momentary and short-term loudness running; `false`
    /// when that meter does not exist yet (nothing measured to restart).
    pub fn reset_loudness(&mut self, target: Option<InputId>) -> bool {
        match target {
            None => self
                .scratch
                .master_loudness
                .as_mut()
                .map(LoudnessMeter::reset_measurement),
            Some(input) => self
                .scratch
                .loudness_inputs
                .iter()
                .position(|candidate| *candidate == input)
                .and_then(|index| self.scratch.input_loudness.get_mut(index))
                .map(LoudnessMeter::reset_measurement),
        }
        .is_some()
    }

    pub(in crate::native_media) fn apply_project_audio_strips(
        &mut self,
        project: &NativeProjectPlan,
    ) -> Result<(), NativeMasterError> {
        let states = self
            .sources
            .keys()
            .map(|input| {
                Ok((
                    *input,
                    native_input_state(project, *input)?,
                    native_input_delay(project, *input)?,
                ))
            })
            .collect::<Result<Vec<_>, NativeMasterError>>()?;
        let mut mixer = self.mixer.clone();
        let mut pending_mixer = self.pending_mixer.clone();
        for (group, state) in project.native_group_states()? {
            mixer.set_group_state(group, state, 0)?;
            pending_mixer.set_group_state(group, state, 0)?;
        }
        project.apply_group_topology(&mut mixer)?;
        project.apply_group_topology(&mut pending_mixer)?;
        for (bus, state) in project.native_aux_states()? {
            mixer.set_aux_bus_state(bus, state, 0)?;
            pending_mixer.set_aux_bus_state(bus, state, 0)?;
        }
        for bus in fm_model::AuxBusNumber::ALL {
            let dsp = project.aux_bus_dsp(bus);
            mixer.set_aux_dsp(native_aux_bus(bus), &dsp)?;
            pending_mixer.set_aux_dsp(native_aux_bus(bus), &dsp)?;
        }
        for (input, state, delay) in states {
            let sends = project
                .audio_strip(input)
                .ok_or(NativeMasterError::MissingAudioRoute { input })?
                .sends;
            apply_strip_sends(&mut mixer, input, sends)?;
            apply_strip_sends(&mut pending_mixer, input, sends)?;
            mixer
                .set_input_delay(input, delay)
                .map_err(|_| NativeMasterError::BoundsExceeded)?;
            pending_mixer
                .set_input_delay(input, delay)
                .map_err(|_| NativeMasterError::BoundsExceeded)?;
            mixer.set_input_state(input, state, 0)?;
            pending_mixer.set_input_state(input, state, 0)?;
        }
        self.mixer = mixer;
        self.pending_mixer = pending_mixer;
        Ok(())
    }

    /// Renders this frame's audio for every logical output whose map names an
    /// input, a legacy project audio bus, or a secondary mix (SW-012/IN-023).
    ///
    /// Program/Master and aux-bus maps keep the capture path's existing
    /// blocks; a Silent map becomes silence, an Input map the input's rendered
    /// program samples, a Bus map the legacy project bus graph's Program gain,
    /// and a Mix map that mix's Program route with its exact transition
    /// crossfade and one-frame-delayed nested reads. The output's own
    /// Fade-to-Black trajectory applies after the route.
    fn render_logical_output_audio(
        &mut self,
        frame: &FrameResult,
        timing: MediaTiming,
        samples: usize,
        project: Option<&NativeProjectPlan>,
    ) -> Result<(), NativeMasterError> {
        self.logical_output_audio.clear();
        let bank_frame = frame.secondary_mixes.frame;
        self.mix_audio_history.push_back((
            bank_frame,
            frame
                .secondary_mixes
                .mixes
                .iter()
                .map(|mix| (mix.mix, mix.audio))
                .collect(),
        ));
        while self.mix_audio_history.len() > MAX_MIX_AUDIO_HISTORY {
            self.mix_audio_history.pop_front();
        }
        let channels = self.format.channels.channels().len();
        for slot in &frame.logical_outputs.outputs {
            let Some(Ok(plan)) = slot else {
                continue;
            };
            if matches!(plan.audio, fm_switcher::AudioSource::Master) {
                continue;
            }
            let mut planes = vec![vec![0.0_f32; samples]; channels];
            match plan.audio {
                fm_switcher::AudioSource::Silent => {}
                fm_switcher::AudioSource::Input(input) => {
                    if let Some(source) = self.scratch.rendered.get(&input) {
                        add_audio_planes(&mut planes, source, samples, 1.0);
                    }
                }
                fm_switcher::AudioSource::Bus(bus) => {
                    let gain = project.map_or(1.0, |project| {
                        #[allow(clippy::cast_precision_loss)]
                        {
                            project.audio_bus_gain(bus) as f32
                        }
                    });
                    if gain != 0.0 {
                        add_audio_planes(&mut planes, &self.scratch.mix, samples, gain);
                    }
                }
                fm_switcher::AudioSource::Mix(audio) => {
                    mix_audio_planes(
                        &mut planes,
                        audio,
                        1.0,
                        &self.mix_audio_history,
                        &self.scratch.rendered,
                        samples,
                        0,
                    );
                }
                fm_switcher::AudioSource::Master => unreachable!("filtered above"),
            }
            apply_fade_to_black_audio(&mut planes, samples, frame.fade_to_black_for(plan.output));
            self.logical_output_audio.push((
                plan.output,
                AudioBlock::new(
                    timing,
                    self.format.sample_rate,
                    self.format.channels.clone(),
                    planes,
                )?,
            ));
        }
        Ok(())
    }

    /// The last rendered block as it was before Fade to Black, while Fade
    /// to Black is fading and some output is excluded from it (SW-004).
    pub const fn take_live_audio(&mut self) -> Option<AudioBlock> {
        self.live_audio.take()
    }

    /// The last rendered block for every output Fade to Black fades over
    /// its own duration on a different trajectory (SW-004).
    pub fn take_override_audio(&mut self) -> Vec<(OutputId, AudioBlock)> {
        core::mem::take(&mut self.override_audio)
    }

    /// This frame's rendered audio for every logical output whose map names
    /// an input or a secondary mix (SW-012/IN-023), by output.
    pub fn take_logical_output_audio(&mut self) -> Vec<(OutputId, AudioBlock)> {
        core::mem::take(&mut self.logical_output_audio)
    }

    /// Replaces a strip's or the Master bus's reference plugin chain
    /// (AU-006). The next rendered frame processes through it.
    ///
    /// # Errors
    ///
    /// Returns a reference-processor refusal for an unsupported plugin, an
    /// invalid state, or a missing strip.
    pub fn set_audio_plugin_chain(
        &mut self,
        target: fm_types::strip_dsp::StripDspTarget,
        chain: &fm_plugin_host_api::PluginChain,
    ) -> Result<(), NativeMasterError> {
        #[allow(clippy::cast_precision_loss)] // 48 kHz is exact in f32
        let rate = self.format.sample_rate.hertz() as f32;
        match target {
            fm_types::strip_dsp::StripDspTarget::Master => {
                let stage = if chain.is_empty() {
                    None
                } else {
                    Some(Box::new(NativeMasterPluginStage(
                        ReferenceRack::new(chain, rate)
                            .map_err(NativeMasterError::PluginReference)?,
                    ))
                        as Box<dyn fm_audio::MasterPluginStage>)
                };
                self.mixer.set_master_plugins(stage.clone());
                self.pending_mixer.set_master_plugins(stage);
            }
            fm_types::strip_dsp::StripDspTarget::Input(input) => {
                if !self.sources.contains_key(&input) {
                    return Err(NativeMasterError::MissingAudioRoute { input });
                }
                if chain.is_empty() {
                    self.plugin_racks.remove(&input);
                } else {
                    self.plugin_racks.insert(
                        input,
                        ReferenceRack::new(chain, rate)
                            .map_err(NativeMasterError::PluginReference)?,
                    );
                }
            }
            // An aux bus carries a DSP chain but no plugin chain.
            fm_types::strip_dsp::StripDspTarget::Aux(_) => {}
        }
        Ok(())
    }

    /// Applies a realized strip group membership, group level, group solo,
    /// group parent, or solo-mode change (AU-001) to the ordinary and
    /// clip-local mixers as one preflighted transaction. A group fader ramps
    /// like a strip fader; solos, parents, and the mode take effect at the
    /// next rendered sample.
    ///
    /// # Errors
    ///
    /// Returns a missing-route or mixer resource-bound failure without changing
    /// any mixer.
    #[allow(clippy::too_many_lines)] // one arm per realized mixer change
    pub fn apply_audio_mixer_update(
        &mut self,
        update: &fm_engine::EngineAudioMixerUpdate,
    ) -> Result<(), NativeMasterError> {
        // A plugin chain is a rack beside the mixer, not a mixer edit (AU-006).
        if let fm_engine::EngineAudioMixerUpdate::PluginChain { target, ref chain } = *update {
            self.set_audio_plugin_chain(target, chain)?;
            return Ok(());
        }
        // A loudness reset restarts a meter and touches no mixer (AU-005).
        if let fm_engine::EngineAudioMixerUpdate::LoudnessReset { target } = *update {
            self.reset_loudness(match target {
                fm_types::strip_dsp::StripDspTarget::Master => None,
                fm_types::strip_dsp::StripDspTarget::Input(input) => Some(input),
                // An aux bus reports no loudness.
                fm_types::strip_dsp::StripDspTarget::Aux(_) => return Ok(()),
            });
            return Ok(());
        }
        // The Master DSP chain runs on the ordinary Program bus only; a
        // clip-local stinger mixer's strips follow their strip chains.
        let apply = |mixer: &mut MasterMixer, master: bool| -> Result<(), NativeMasterError> {
            match *update {
                fm_engine::EngineAudioMixerUpdate::Membership { input, group } => {
                    let Some(mut state) = mixer.input_state(input) else {
                        return Ok(());
                    };
                    state.group = group.map(native_mixer_group);
                    mixer.set_input_state(input, state, 0)?;
                }
                fm_engine::EngineAudioMixerUpdate::GroupLevel { group, state } => {
                    mixer.set_group_state(
                        native_mixer_group(group),
                        native_group_state(state.gain_millidb, state.muted)?,
                        LIVE_INPUT_GAIN_RAMP_SAMPLES,
                    )?;
                }
                fm_engine::EngineAudioMixerUpdate::GroupSolo { group, soloed } => {
                    mixer.set_group_soloed(native_mixer_group(group), soloed);
                }
                fm_engine::EngineAudioMixerUpdate::GroupParent { group, parent } => {
                    mixer.set_group_parent(
                        native_mixer_group(group),
                        parent.map(native_mixer_group),
                    )?;
                }
                fm_engine::EngineAudioMixerUpdate::SoloMode(mode) => {
                    mixer.set_solo_mode(native_solo_mode(mode));
                }
                // The monitor output plays the rendered bus; the mixers
                // never see its device or level.
                fm_engine::EngineAudioMixerUpdate::MonitorDevice(_)
                | fm_engine::EngineAudioMixerUpdate::MonitorLevel(_)
                | fm_engine::EngineAudioMixerUpdate::LoudnessReset { .. }
                | fm_engine::EngineAudioMixerUpdate::PluginChain { .. }
                | fm_engine::EngineAudioMixerUpdate::OutputAuxBus { .. }
                | fm_engine::EngineAudioMixerUpdate::OutputMixMinus { .. }
                | fm_engine::EngineAudioMixerUpdate::AuxBusDevice { .. }
                // The daemon's OMT audio senders take the rendered bus; the
                // mixers never see them.
                | fm_engine::EngineAudioMixerUpdate::AuxBusOmt { .. } => {}
                // An aux bus fader ramps like a group fader (AU-002).
                fm_engine::EngineAudioMixerUpdate::AuxBusLevel { bus, state } => {
                    mixer.set_aux_bus_state(
                        native_aux_bus(bus),
                        native_group_state(state.gain_millidb, state.muted)?,
                        LIVE_INPUT_GAIN_RAMP_SAMPLES,
                    )?;
                }
                fm_engine::EngineAudioMixerUpdate::AuxBusDsp { bus, ref chain } => {
                    mixer.set_aux_dsp(native_aux_bus(bus), chain)?;
                }
                // A chain glides or crossfades from the next rendered sample
                // (AU-005).
                fm_engine::EngineAudioMixerUpdate::StripDsp { target, ref chain } => match target {
                    fm_types::strip_dsp::StripDspTarget::Master => {
                        if master {
                            mixer.set_master_dsp(chain)?;
                        }
                    }
                    fm_types::strip_dsp::StripDspTarget::Aux(bus) => {
                        mixer.set_aux_dsp(native_aux_bus(bus), chain)?;
                    }
                    fm_types::strip_dsp::StripDspTarget::Input(input) => {
                        if mixer.input_state(input).is_some() {
                            mixer.set_input_dsp(input, chain)?;
                        }
                    }
                },
            }
            Ok(())
        };
        if let fm_engine::EngineAudioMixerUpdate::Membership { input, .. } = *update
            && self.mixer.input_state(input).is_none()
        {
            return Err(NativeMasterError::MissingAudioRoute { input });
        }
        let mut mixer = self.mixer.clone();
        let mut pending_mixer = self.pending_mixer.clone();
        apply(&mut mixer, true)?;
        apply(&mut pending_mixer, true)?;
        let mut stinger_mixers = Vec::new();
        if let Some(playback) = &self.stinger_audio {
            for (&media, master) in &playback.masters {
                let mut stinger_mixer = master.mixer.clone();
                let mut stinger_pending_mixer = master.pending_mixer.clone();
                apply(&mut stinger_mixer, false)?;
                apply(&mut stinger_pending_mixer, false)?;
                stinger_mixers.push((media, stinger_mixer, stinger_pending_mixer));
            }
        }
        self.mixer = mixer;
        self.pending_mixer = pending_mixer;
        if let Some(playback) = &mut self.stinger_audio {
            for (media, mixer, pending_mixer) in stinger_mixers {
                let Some(master) = playback.masters.get_mut(&media) else {
                    return Err(NativeMasterError::InvalidFormat);
                };
                master.mixer = mixer;
                master.pending_mixer = pending_mixer;
            }
        }
        Ok(())
    }

    /// Silences `inputs` while their pictures are frozen (SW-016). The
    /// strip state, delay line, and user mute are untouched; unfreezing
    /// restores the live mix at the same instant as the live picture.
    pub fn set_frozen_inputs(&mut self, inputs: impl IntoIterator<Item = InputId>) {
        self.frozen_inputs.clear();
        self.frozen_inputs.extend(inputs);
    }

    /// Applies one scheduled strip update to the ordinary and clip-local
    /// mixers as one preflighted transaction.
    ///
    /// # Errors
    ///
    /// Returns a missing-route or mixer resource-bound failure without changing
    /// any mixer.
    pub fn set_input_audio_strip(
        &mut self,
        input: InputId,
        strip: InputAudioStripState,
    ) -> Result<(), NativeMasterError> {
        let delay = usize::try_from(strip.delay_samples.get())
            .map_err(|_| NativeMasterError::BoundsExceeded)?;
        let mut state = native_audio_input_state(strip)?;
        // A strip move keeps the strip's group (AU-001).
        state.group = self
            .mixer
            .input_state(input)
            .ok_or(NativeMasterError::MissingAudioRoute { input })?
            .group;

        let mut mixer = self.mixer.clone();
        let mut pending_mixer = self.pending_mixer.clone();
        mixer
            .set_input_delay(input, delay)
            .map_err(|_| NativeMasterError::BoundsExceeded)?;
        pending_mixer
            .set_input_delay(input, delay)
            .map_err(|_| NativeMasterError::BoundsExceeded)?;
        mixer.set_input_state(input, state, LIVE_INPUT_GAIN_RAMP_SAMPLES)?;
        pending_mixer.set_input_state(input, state, LIVE_INPUT_GAIN_RAMP_SAMPLES)?;
        apply_strip_sends(&mut mixer, input, strip.sends)?;
        apply_strip_sends(&mut pending_mixer, input, strip.sends)?;

        let mut stinger_mixers = Vec::new();
        if let Some(playback) = &self.stinger_audio {
            for (&media, master) in &playback.masters {
                if master.mixer.input_state(input).is_none() {
                    continue;
                }
                let mut stinger_mixer = master.mixer.clone();
                let mut stinger_pending_mixer = master.pending_mixer.clone();
                stinger_mixer
                    .set_input_delay(input, delay)
                    .map_err(|_| NativeMasterError::BoundsExceeded)?;
                stinger_pending_mixer
                    .set_input_delay(input, delay)
                    .map_err(|_| NativeMasterError::BoundsExceeded)?;
                stinger_mixer.set_input_state(input, state, LIVE_INPUT_GAIN_RAMP_SAMPLES)?;
                stinger_pending_mixer.set_input_state(
                    input,
                    state,
                    LIVE_INPUT_GAIN_RAMP_SAMPLES,
                )?;
                stinger_mixers.push((media, stinger_mixer, stinger_pending_mixer));
            }
        }

        self.mixer = mixer;
        self.pending_mixer = pending_mixer;
        if let Some(playback) = &mut self.stinger_audio {
            for (media, mixer, pending_mixer) in stinger_mixers {
                let Some(master) = playback.masters.get_mut(&media) else {
                    return Err(NativeMasterError::InvalidFormat);
                };
                master.mixer = mixer;
                master.pending_mixer = pending_mixer;
            }
        }
        Ok(())
    }

    #[must_use]
    pub const fn expected_next_frame(&self) -> u64 {
        self.expected_next_frame
    }

    /// Inputs whose audio is decoded from a file by this Master's own
    /// worker (a Stinger clip's media input since startup). Their decode
    /// cursors cannot be retired while the show runs.
    pub fn decoded_inputs(&self) -> impl Iterator<Item = InputId> + '_ {
        self.sources
            .iter()
            .filter(|(_, source)| source.synchronizer.is_some())
            .map(|(input, _)| *input)
    }

    #[must_use]
    pub fn retained_blocks(&self) -> usize {
        self.stinger_masters()
            .fold(self.retained_charge().blocks, |total, master| {
                total.saturating_add(master.retained_charge().blocks)
            })
    }

    #[must_use]
    pub fn retained_samples(&self) -> usize {
        self.stinger_masters()
            .fold(self.retained_charge().samples, |total, master| {
                total.saturating_add(master.retained_charge().samples)
            })
    }

    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.stinger_masters()
            .fold(self.retained_charge().bytes, |total, master| {
                total.saturating_add(master.retained_charge().bytes)
            })
    }

    #[must_use]
    pub fn sink_len(&self) -> usize {
        self.sink.len()
    }

    #[must_use]
    pub const fn sink_telemetry(&self) -> SinkTelemetry {
        self.sink.telemetry()
    }

    #[must_use]
    pub fn audio_telemetry(&self) -> NativeAudioTelemetry {
        let mut telemetry = self.audio_telemetry;
        for master in self.stinger_masters() {
            telemetry.merge(master.audio_telemetry);
        }
        telemetry
    }

    #[must_use]
    pub fn collected_audio(&self) -> impl ExactSizeIterator<Item = &AudioBlock> {
        self.sink.iter()
    }

    fn stinger_masters(&self) -> impl Iterator<Item = &NativeMasterRuntime> {
        self.stinger_audio
            .iter()
            .flat_map(|playback| playback.masters.values().map(Box::as_ref))
    }

    /// Drains completed pages, plans every source for the next absolute frame
    /// interval, and schedules at most one bounded page per source.
    ///
    /// `false` means a non-EOS source does not yet cover the interval and the
    /// native tick must stall. This function never waits for decoder work.
    ///
    /// # Errors
    ///
    /// Returns a sticky fatal worker, decode, timeline, or resource-bound
    /// failure.
    pub fn service_next_frame(&mut self) -> Result<bool, NativeMasterError> {
        if self.failed {
            return Err(NativeMasterError::Failed);
        }
        let result = self.service_next_frame_inner();
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    /// Services ordinary globally-timed audio plus the projected clip-local
    /// Stinger lane without allowing either cursor set to mutate the other.
    ///
    /// # Errors
    ///
    /// Returns a sticky ordinary or clip-local decode, timeline, readiness, or
    /// resource-bound failure.
    pub fn service_project_next_frame(
        &mut self,
        frame: &FrameResult,
        project: &NativeProjectPlan,
    ) -> Result<bool, NativeMasterError> {
        let ordinary_covered = self.service_next_frame()?;
        let stinger_covered = match self.stinger_audio.as_mut() {
            Some(playback) => playback.service(frame, project)?,
            None => stinger_audio_request(project, frame)?
                .is_none_or(|request| request.policy == ModelStingerAudioPolicy::Muted),
        };
        Ok(ordinary_covered && stinger_covered)
    }

    pub(in crate::native_media) fn restart_clip_at(
        &mut self,
        cadence_origin_frame: u64,
    ) -> Result<(), NativeMasterError> {
        self.expected_next_frame = 0;
        self.cadence_origin_frame = cadence_origin_frame;
        self.ready_frame = None;
        self.mixer.reset_runtime_state();
        self.pending_mixer.reset_runtime_state();
        for source in self.sources.values_mut() {
            let Some(synchronizer) = source.synchronizer.as_mut() else {
                continue;
            };
            source.decode_generation = source
                .decode_generation
                .checked_add(1)
                .ok_or(NativeMasterError::BoundsExceeded)?;
            source.restart_decode = true;
            source.next_sample = source.restart_sample;
            source.next_sequence = source.restart_sequence;
            source.end_of_stream = false;
            synchronizer.reset(synchronizer.source_origin(), synchronizer.master_origin());
        }
        Ok(())
    }

    fn service_next_frame_inner(&mut self) -> Result<bool, NativeMasterError> {
        let (start_sample, end_sample) = self.next_frame_sample_span()?;
        self.commit_completed_pages()?;
        self.scratch.uncovered.clear();
        self.scratch.padding_requests.clear();
        for (&input, source) in &mut self.sources {
            if source.explicit_silence
                || source.pushed.is_some()
                || end_sample <= source.audio_start_master_sample
            {
                continue;
            }
            let render_start = start_sample.max(source.audio_start_master_sample);
            let render_samples = usize::try_from(end_sample - render_start)
                .map_err(|_| NativeMasterError::BoundsExceeded)?;
            let render_timing = output_audio_timing(
                self.expected_next_frame,
                render_start,
                end_sample,
                self.format.sample_rate.hertz(),
                self.clock_domain,
            )?;
            let synchronizer = source
                .synchronizer
                .as_mut()
                .ok_or(NativeMasterError::InvalidFormat)?;
            match synchronizer.plan_render(master_audio_interval(render_timing), render_samples) {
                Ok(_) => {}
                Err(fm_audio::AudioSynchronizerError::NeedMoreInput {
                    required_sample, ..
                }) if source.end_of_stream => {
                    self.scratch.padding_requests.push((input, required_sample));
                }
                Err(fm_audio::AudioSynchronizerError::NeedMoreInput { .. }) => {
                    self.scratch.uncovered.push(input);
                }
                Err(error) => return Err(error.into()),
            }
        }
        if !self.scratch.padding_requests.is_empty() {
            self.commit_staged_eos_padding()?;
        }
        self.audio_telemetry.source_stalls = self
            .audio_telemetry
            .source_stalls
            .saturating_add(u64::try_from(self.scratch.uncovered.len()).unwrap_or(u64::MAX));
        self.schedule_refills(end_sample)?;
        let covered = self.scratch.uncovered.is_empty();
        self.ready_frame = covered.then_some((self.expected_next_frame, start_sample, end_sample));
        Ok(covered)
    }

    fn next_frame_sample_span(&self) -> Result<(u64, u64), NativeMasterError> {
        let cadence_frame = self
            .cadence_origin_frame
            .checked_add(self.expected_next_frame)
            .ok_or(NativeMasterError::BoundsExceeded)?;
        let (origin, _) = absolute_frame_sample_span(
            self.cadence_origin_frame,
            self.format.sample_rate.hertz(),
            self.frame_rate,
        )?;
        let (start, end) = absolute_frame_sample_span(
            cadence_frame,
            self.format.sample_rate.hertz(),
            self.frame_rate,
        )?;
        Ok((
            start
                .checked_sub(origin)
                .ok_or(NativeMasterError::BoundsExceeded)?,
            end.checked_sub(origin)
                .ok_or(NativeMasterError::BoundsExceeded)?,
        ))
    }

    fn commit_staged_eos_padding(&mut self) -> Result<(), NativeMasterError> {
        self.scratch.padding_spans.clear();
        self.scratch.padding_sources.clear();
        let mut retained = self.retained_charge();
        for &(input, required_sample) in &self.scratch.padding_requests {
            if self.scratch.padding_sources.len() == self.scratch.padding_sources.capacity() {
                return Err(NativeMasterError::BoundsExceeded);
            }
            let source = self
                .sources
                .get(&input)
                .ok_or(NativeMasterError::DecodeContract { input })?;
            let staged = stage_eos_padding_source(
                input,
                required_sample,
                source,
                self.limits,
                &mut self.scratch.padding_spans,
            )?;
            retained = retained
                .checked_add(staged.page.charge)
                .ok_or(NativeMasterError::BoundsExceeded)?;
            validate_retained_bounds(retained, self.limits)?;
            self.scratch.padding_sources.push(staged);
        }
        for staged in &self.scratch.padding_sources {
            let source =
                self.sources
                    .get_mut(&staged.input)
                    .ok_or(NativeMasterError::DecodeContract {
                        input: staged.input,
                    })?;
            source
                .synchronizer
                .as_mut()
                .ok_or(NativeMasterError::InvalidFormat)?
                .push_silence_batch(
                    &self.scratch.padding_spans[staged.span_start..staged.span_end],
                )?;
            source.next_sample = staged.page.next_sample;
            source.next_sequence = staged.page.next_sequence;
            self.audio_telemetry.eos_padding_blocks = self
                .audio_telemetry
                .eos_padding_blocks
                .saturating_add(u64::try_from(staged.page.charge.blocks).unwrap_or(u64::MAX));
            self.audio_telemetry.eos_padding_samples = self
                .audio_telemetry
                .eos_padding_samples
                .saturating_add(u64::try_from(staged.page.charge.samples).unwrap_or(u64::MAX));
        }
        observe_retained_peak(&mut self.audio_telemetry, retained);
        Ok(())
    }

    fn commit_completed_pages(&mut self) -> Result<(), NativeMasterError> {
        self.scratch.completed.clear();
        loop {
            match self.worker.results.try_recv() {
                Ok(result) => self.scratch.completed.push(result),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    return Err(self.worker.disconnected_error());
                }
            }
        }
        self.scratch.validated.clear();
        let mut retained = self.retained_charge();
        while let Some(completed) = self.scratch.completed.pop() {
            let input = completed.input;
            let source = self
                .sources
                .get_mut(&input)
                .ok_or(NativeMasterError::DecodeContract { input })?;
            if completed.reservation.generation != source.decode_generation {
                if source.in_flight == Some(completed.reservation) {
                    source.in_flight = None;
                }
                self.release_reservation(completed.reservation.charge)?;
                continue;
            }
            self.audio_telemetry.positioned_blocks = self
                .audio_telemetry
                .positioned_blocks
                .saturating_add(completed.positioned_blocks);
            self.audio_telemetry.positioned_samples = self
                .audio_telemetry
                .positioned_samples
                .saturating_add(completed.positioned_samples);
            let window = completed
                .window
                .map_err(|error| NativeMasterError::Ffmpeg { input, error })?;
            validate_audio_window_contract(input, &window, completed.reservation.count)?;
            let source = self
                .sources
                .get(&input)
                .ok_or(NativeMasterError::DecodeContract { input })?;
            if source.in_flight != Some(completed.reservation) || source.end_of_stream {
                return Err(NativeMasterError::DecodeContract { input });
            }
            let page = validate_audio_page(input, source, &window.blocks, self.clock_domain)?;
            validate_page_bounds(&page, self.limits)?;
            retained = retained
                .checked_add(page.charge)
                .ok_or(NativeMasterError::BoundsExceeded)?;
            validate_retained_bounds(retained, self.limits)?;
            self.scratch.validated.push(ValidatedCompletedAudioPage {
                input,
                reservation: completed.reservation,
                window,
                page,
            });
        }
        while let Some(validated) = self.scratch.validated.pop() {
            let source = self.sources.get_mut(&validated.input).ok_or(
                NativeMasterError::DecodeContract {
                    input: validated.input,
                },
            )?;
            commit_audio_page(source, &validated.window.blocks, validated.page)?;
            source.in_flight = None;
            source.end_of_stream = validated.window.end_of_stream;
            self.release_reservation(validated.reservation.charge)?;
        }
        observe_retained_peak(&mut self.audio_telemetry, retained);
        Ok(())
    }

    fn schedule_refills(&mut self, requested_end: u64) -> Result<(), NativeMasterError> {
        let mut reserved = self
            .sources
            .values()
            .filter_map(|source| source.in_flight.map(|reservation| reservation.charge))
            .try_fold(NativeAudioCharge::default(), NativeAudioCharge::checked_add)
            .ok_or(NativeMasterError::BoundsExceeded)?;
        let retained = self.retained_charge();
        self.prepare_refill_order();
        for index in 0..self.scratch.inputs.len() {
            let input = self.scratch.inputs[index];
            let Some((request, reservation)) =
                self.plan_refill(input, requested_end, retained, reserved)?
            else {
                continue;
            };
            let Some(sender) = self.worker.requests.as_ref() else {
                return Err(self.worker.disconnected_error());
            };
            match sender.try_send(request) {
                Ok(()) => {}
                Err(TrySendError::Disconnected(_)) => {
                    return Err(self.worker.disconnected_error());
                }
                Err(TrySendError::Full(_)) => return Err(NativeMasterError::WorkerQueueFull),
            }
            self.sources
                .get_mut(&input)
                .ok_or(NativeMasterError::DecodeContract { input })?
                .in_flight = Some(reservation);
            self.sources
                .get_mut(&input)
                .ok_or(NativeMasterError::DecodeContract { input })?
                .restart_decode = false;
            reserved = reserved
                .checked_add(reservation.charge)
                .ok_or(NativeMasterError::BoundsExceeded)?;
            self.record_reservation(reservation.charge);
        }
        Ok(())
    }

    fn plan_refill(
        &self,
        input: InputId,
        requested_end: u64,
        retained: NativeAudioCharge,
        reserved: NativeAudioCharge,
    ) -> Result<Option<(NativeAudioDecodeRequest, NativeAudioReservation)>, NativeMasterError> {
        let source = self
            .sources
            .get(&input)
            .ok_or(NativeMasterError::DecodeContract { input })?;
        if source.explicit_silence || source.pushed.is_some() {
            return Ok(None);
        }
        let synchronizer = source
            .synchronizer
            .as_ref()
            .ok_or(NativeMasterError::InvalidFormat)?;
        let occupancy = synchronizer.telemetry();
        let needs_coverage = self.scratch.uncovered.contains(&input);
        if source.end_of_stream
            || source.in_flight.is_some()
            || (!needs_coverage && requested_end <= source.audio_start_master_sample)
            || (!needs_coverage && occupancy.buffered_blocks() > AUDIO_REFILL_LOW_WATERMARK)
        {
            return Ok(None);
        }
        let available_blocks = usize::try_from(self.limits.max_blocks_per_source.get())
            .unwrap_or(usize::MAX)
            .saturating_sub(occupancy.buffered_blocks());
        let count = available_blocks
            .min(usize::try_from(self.limits.max_blocks_per_page.get()).unwrap_or(usize::MAX));
        let Some(mut count) = u32::try_from(count).ok().and_then(NonZeroU32::new) else {
            return if needs_coverage {
                Err(NativeMasterError::BoundsExceeded)
            } else {
                Ok(None)
            };
        };
        let source_limits = synchronizer.limits();
        // A source's share of the retained budget can be smaller than one full
        // proportional page, so the page shrinks block by block until the
        // source can hold it instead of refusing every refill it could take.
        // The global budget stays all-or-nothing.
        let charge = loop {
            let samples = proportional_page_samples(count, self.limits)?;
            let charge = NativeAudioCharge {
                blocks: count.get() as usize,
                samples,
                bytes: audio_sample_bytes(samples, synchronizer.channel_layout().channels().len())?,
            };
            let exceeds_source = occupancy
                .buffered_samples()
                .checked_add(charge.samples)
                .is_none_or(|samples| samples > source_limits.max_samples())
                || occupancy
                    .buffered_bytes()
                    .checked_add(charge.bytes)
                    .is_none_or(|bytes| bytes > source_limits.max_bytes());
            match NonZeroU32::new(count.get() - 1) {
                Some(smaller) if exceeds_source => count = smaller,
                _ => break charge,
            }
        };
        let exceeds_bounds = retained
            .checked_add(reserved)
            .and_then(|allocated| allocated.checked_add(charge))
            .is_none_or(|allocated| validate_retained_bounds(allocated, self.limits).is_err())
            || occupancy
                .buffered_samples()
                .checked_add(charge.samples)
                .is_none_or(|samples| samples > source_limits.max_samples())
            || occupancy
                .buffered_bytes()
                .checked_add(charge.bytes)
                .is_none_or(|bytes| bytes > source_limits.max_bytes());
        if exceeds_bounds {
            return if needs_coverage {
                Err(NativeMasterError::BoundsExceeded)
            } else {
                Ok(None)
            };
        }
        let reservation = NativeAudioReservation {
            count,
            charge,
            generation: source.decode_generation,
        };
        Ok(Some((
            NativeAudioDecodeRequest {
                input,
                count,
                max_samples: charge.samples,
                max_bytes: charge.bytes,
                generation: source.decode_generation,
                restart: source.restart_decode,
                restart_target_ordinal: source.restart_target_ordinal,
                max_position_blocks: self.limits.max_position_blocks,
            },
            reservation,
        )))
    }

    fn prepare_refill_order(&mut self) {
        self.scratch.inputs.clear();
        self.scratch
            .inputs
            .extend(self.scratch.uncovered.iter().copied());
        self.scratch.inputs.extend(
            self.sources
                .keys()
                .filter(|input| !self.scratch.uncovered.contains(input))
                .copied(),
        );
    }

    pub(in crate::native_media) fn retained_charge(&self) -> NativeAudioCharge {
        self.sources
            .values()
            .fold(NativeAudioCharge::default(), |total, source| {
                match source.synchronizer.as_ref() {
                    Some(synchronizer) => {
                        let telemetry = synchronizer.telemetry();
                        total
                            .checked_add(NativeAudioCharge {
                                blocks: telemetry.buffered_blocks(),
                                samples: telemetry.buffered_samples(),
                                bytes: telemetry.buffered_bytes(),
                            })
                            .unwrap_or(NativeAudioCharge {
                                blocks: usize::MAX,
                                samples: usize::MAX,
                                bytes: usize::MAX,
                            })
                    }
                    None => total,
                }
            })
    }

    fn record_reservation(&mut self, charge: NativeAudioCharge) {
        self.audio_telemetry.reservation_requests =
            self.audio_telemetry.reservation_requests.saturating_add(1);
        self.audio_telemetry.reserved_blocks = self
            .audio_telemetry
            .reserved_blocks
            .saturating_add(charge.blocks);
        self.audio_telemetry.reserved_samples = self
            .audio_telemetry
            .reserved_samples
            .saturating_add(charge.samples);
        self.audio_telemetry.reserved_bytes = self
            .audio_telemetry
            .reserved_bytes
            .saturating_add(charge.bytes);
        self.audio_telemetry.peak_reserved_blocks = self
            .audio_telemetry
            .peak_reserved_blocks
            .max(self.audio_telemetry.reserved_blocks);
        self.audio_telemetry.peak_reserved_samples = self
            .audio_telemetry
            .peak_reserved_samples
            .max(self.audio_telemetry.reserved_samples);
        self.audio_telemetry.peak_reserved_bytes = self
            .audio_telemetry
            .peak_reserved_bytes
            .max(self.audio_telemetry.reserved_bytes);
    }

    fn release_reservation(&mut self, charge: NativeAudioCharge) -> Result<(), NativeMasterError> {
        let current = NativeAudioCharge {
            blocks: self.audio_telemetry.reserved_blocks,
            samples: self.audio_telemetry.reserved_samples,
            bytes: self.audio_telemetry.reserved_bytes,
        };
        let next = current
            .checked_sub(charge)
            .ok_or(NativeMasterError::BoundsExceeded)?;
        self.audio_telemetry.reserved_blocks = next.blocks;
        self.audio_telemetry.reserved_samples = next.samples;
        self.audio_telemetry.reserved_bytes = next.bytes;
        Ok(())
    }

    /// Mixes the serviced Program interval, retains a copy in the bounded fake
    /// sink, and discards the authoritative owned block. Fade linearly weights
    /// both sources across the exact interval; Cut keeps one source at unity.
    ///
    /// This method performs no probe, decode, channel mapping, or blocking wait.
    ///
    /// # Errors
    ///
    /// Returns a sticky fatal frame-order, readiness, coalescing, mix, timing,
    /// sink, or resource-bound failure.
    pub fn render_frame(&mut self, frame: &FrameResult) -> Result<(), NativeMasterError> {
        self.render_frame_audio(frame).map(drop)
    }

    /// Input `input`'s own audio in the last rendered frame, before its
    /// strip, fader, and the mix (OR-012 replay recording): one plane per
    /// Program channel. `None` for an input without audio, one that is
    /// explicitly silent, or before the first render.
    #[must_use]
    pub fn rendered_input_audio(&self, input: InputId) -> Option<Vec<Vec<f32>>> {
        let samples = self.scratch.rendered_samples;
        if samples == 0
            || self
                .sources
                .get(&input)
                .is_none_or(|source| source.explicit_silence)
        {
            return None;
        }
        let planes = self.scratch.rendered.get(&input)?;
        planes
            .iter()
            .map(|plane| plane.get(..samples).map(<[f32]>::to_vec))
            .collect()
    }

    /// Mixes one serviced authoritative Program interval and returns its exact
    /// owned audio block. A clone is retained in the bounded fake sink so
    /// existing diagnostics remain identical to [`Self::render_frame`].
    ///
    /// Fade, Wipe, `AlphaFade`, Slide, and Zoom linearly weight both sources across the exact interval;
    /// Cut keeps one source at unity. This method performs no probe, decode,
    /// channel mapping, or blocking wait.
    ///
    /// # Errors
    ///
    /// Returns a sticky fatal frame-order, readiness, coalescing, mix, timing,
    /// sink, or resource-bound failure. A failed frame does not advance the
    /// frame cursor or clear its serviced readiness state.
    pub fn render_frame_audio(
        &mut self,
        frame: &FrameResult,
    ) -> Result<AudioBlock, NativeMasterError> {
        if self.failed {
            return Err(NativeMasterError::Failed);
        }
        let result = self.render_frame_audio_inner(frame);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    /// Routes schema scene audio to its terminal leaf or explicit silence
    /// before applying the existing native transition mix plan.
    ///
    /// # Errors
    ///
    /// Returns a sticky route, readiness, mix, timing, sink, or resource failure.
    pub fn render_project_frame_audio(
        &mut self,
        frame: &FrameResult,
        project: &NativeProjectPlan,
    ) -> Result<AudioBlock, NativeMasterError> {
        if self.failed {
            return Err(NativeMasterError::Failed);
        }
        let result = self.render_frame_audio_inner_with_project(frame, Some(project));
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    #[allow(clippy::too_many_lines)]
    fn render_frame_audio_inner(
        &mut self,
        frame: &FrameResult,
    ) -> Result<AudioBlock, NativeMasterError> {
        self.render_frame_audio_inner_with_project(frame, None)
    }

    #[allow(clippy::too_many_lines)]
    fn render_frame_audio_inner_with_project(
        &mut self,
        frame: &FrameResult,
        project: Option<&NativeProjectPlan>,
    ) -> Result<AudioBlock, NativeMasterError> {
        let actual = frame.frame.get();
        if actual != self.expected_next_frame {
            return Err(NativeMasterError::UnexpectedFrame {
                expected: self.expected_next_frame,
                actual,
            });
        }
        let Some((ready_frame, start_sample, end_sample)) = self.ready_frame else {
            return Err(NativeMasterError::FrameNotReady(actual));
        };
        if ready_frame != actual {
            return Err(NativeMasterError::FrameNotReady(actual));
        }
        let timing = output_audio_timing(
            actual,
            start_sample,
            end_sample,
            self.format.sample_rate.hertz(),
            self.clock_domain,
        )?;
        let samples = usize::try_from(end_sample - start_sample)
            .map_err(|_| NativeMasterError::BoundsExceeded)?;
        if self.sink.policy() == OverflowPolicy::Reject && self.sink.len() == self.sink.capacity() {
            return Err(NativeMasterError::SinkRejected);
        }
        let audio_program = frame
            .secondary_mixes
            .main_program_frame()
            .unwrap_or(frame.program);
        let strip_plan = match project {
            Some(project) => native_project_audio_mix_plan(project, audio_program)?,
            None => native_audio_mix_plan(audio_program)?,
        };
        self.scratch.plans.clear();
        self.scratch.rendered_samples = samples;
        for (&input, source) in &mut self.sources {
            if source.explicit_silence {
                continue;
            }
            let output = self
                .scratch
                .rendered
                .get_mut(&input)
                .ok_or(NativeMasterError::DecodeContract { input })?;
            for plane in &mut *output {
                plane[..samples].fill(0.0);
            }
            if let Some(pushed) = source.pushed.as_mut() {
                while pushed
                    .frames
                    .first_key_value()
                    .is_some_and(|(&pushed_frame, _)| pushed_frame < actual)
                {
                    pushed.frames.pop_first();
                }
                if let Some(planes) = pushed.frames.remove(&actual) {
                    for (plane, input_plane) in output.iter_mut().zip(planes) {
                        if input_plane.len() == samples {
                            plane[..samples].copy_from_slice(&input_plane);
                        } else {
                            plane[..samples].copy_from_slice(
                                &fm_engine::fm_playback::resample_linear(&input_plane, samples),
                            );
                        }
                    }
                }
                continue;
            }
            if end_sample <= source.audio_start_master_sample {
                continue;
            }
            let render_start = start_sample.max(source.audio_start_master_sample);
            let output_offset = usize::try_from(render_start - start_sample)
                .map_err(|_| NativeMasterError::BoundsExceeded)?;
            let render_samples = samples
                .checked_sub(output_offset)
                .ok_or(NativeMasterError::BoundsExceeded)?;
            let render_timing = output_audio_timing(
                actual,
                render_start,
                end_sample,
                self.format.sample_rate.hertz(),
                self.clock_domain,
            )?;
            let synchronizer = source
                .synchronizer
                .as_mut()
                .ok_or(NativeMasterError::InvalidFormat)?;
            let render_plan =
                synchronizer.plan_render(master_audio_interval(render_timing), render_samples)?;
            synchronizer.render_planned_planes(render_plan, output, output_offset)?;
            self.scratch.plans.push((input, render_plan));
        }
        // A frozen input contributes silence to Program, aux buses, and
        // monitor without changing its strip or delay line (SW-016).
        for &input in &self.frozen_inputs {
            if let Some(planes) = self.scratch.rendered.get_mut(&input) {
                for plane in planes {
                    plane[..samples].fill(0.0);
                }
            }
        }
        // Every strip's plugin chain processes its rendered block before the
        // mixer reads it (AU-006). A failed render leaves the scratch to be
        // refilled next frame, so processors never see stale samples twice.
        for (input, rack) in &mut self.plugin_racks {
            if self.frozen_inputs.contains(input) {
                continue;
            }
            if let Some(planes) = self.scratch.rendered.get_mut(input) {
                rack.process(planes, samples);
            }
        }
        self.pending_mixer.copy_runtime_state_from(&self.mixer)?;
        self.sync_loudness_meters()?;
        // Stinger clip-local audio joins Program ahead of the Master chain,
        // so it is processed, clipped, and metered like the strips.
        let stinger_clip = match project {
            Some(project) => {
                let request = stinger_audio_request(project, frame)?;
                match self.stinger_audio.as_mut() {
                    Some(playback) => playback.render(frame, project)?,
                    None if request
                        .is_none_or(|request| request.policy == ModelStingerAudioPolicy::Muted) =>
                    {
                        None
                    }
                    None => return Err(NativeMasterError::InvalidFormat),
                }
            }
            None => None,
        };
        let insert = match &stinger_clip {
            Some((request, clip)) => stinger_insert(
                request.policy,
                clip.as_ref(),
                &self.scratch.silence,
                samples,
                &self.format,
            )?,
            None => None,
        };
        let mut active_video_inputs = [strip_plan.primary; 2];
        let active_video_input_count = if let Some((secondary, _)) = strip_plan.secondary {
            active_video_inputs[1] = secondary;
            2
        } else {
            1
        };
        let active_video_inputs = &active_video_inputs[..active_video_input_count];
        // A project output that hears an aux bus can leave one strip out of
        // its feed (AU-002 mix-minus). Each such output gets its own plane
        // set, summed in the same pass as the buses.
        let channels = self.format.channels.channels().len();
        self.scratch.aux_mix_minus_configs.clear();
        self.scratch.aux_mix_minus_outputs.clear();
        if let Some(project) = project {
            for (&output, &input) in project.output_mix_minus_map() {
                let Some(bus) = project.output_aux_bus(output) else {
                    continue;
                };
                self.scratch
                    .aux_mix_minus_configs
                    .push((native_aux_bus(bus), input));
                self.scratch.aux_mix_minus_outputs.push(output);
            }
        }
        let feed_planes = self.scratch.aux_mix_minus_configs.len() * channels;
        if self.scratch.aux_mix_minus.len() < feed_planes {
            self.scratch.aux_mix_minus.resize(feed_planes, Vec::new());
        }
        for plane in &mut self.scratch.aux_mix_minus {
            if plane.len() < samples {
                plane.resize(samples, 0.0);
            }
        }
        self.scratch
            .aux_mix_minus_meters
            .resize(feed_planes, ChannelMeter::default());
        if let Some(project) = project {
            self.scratch.monitor_solo = mix_project_audio_strips(
                &mut self.pending_mixer,
                timing,
                samples,
                project,
                strip_plan,
                active_video_inputs,
                &self.sources,
                &self.scratch.rendered,
                (&mut self.scratch.mix, &mut self.scratch.monitor),
                self.format.sample_rate,
                &self.format.channels,
                MixerMeterSlices {
                    master: &mut self.scratch.master_meters,
                    inputs: &mut self.scratch.input_meters,
                    monitor: &mut self.scratch.monitor_meters,
                    loudness: Some(&mut self.scratch.input_loudness),
                },
                insert,
                AuxBusOutput {
                    planes: &mut self.scratch.aux,
                    meters: &mut self.scratch.aux_meters,
                    mix_minus: (!self.scratch.aux_mix_minus_configs.is_empty()).then(|| {
                        AuxMixMinusFeeds {
                            configs: &self.scratch.aux_mix_minus_configs,
                            planes: &mut self.scratch.aux_mix_minus,
                            meters: &mut self.scratch.aux_mix_minus_meters,
                        }
                    }),
                },
            )?;
        } else {
            let primary = planar_audio_submission(
                strip_plan.primary,
                strip_plan.primary,
                strip_plan.primary_gain,
                samples,
                self.format.sample_rate,
                &self.format.channels,
                &self.sources,
                &self.scratch.rendered,
            )?;
            let secondary = strip_plan
                .secondary
                .map(|(input, gain)| {
                    planar_audio_submission(
                        input,
                        input,
                        gain,
                        samples,
                        self.format.sample_rate,
                        &self.format.channels,
                        &self.sources,
                        &self.scratch.rendered,
                    )
                })
                .transpose()?
                .flatten();
            match (primary, secondary) {
                (Some(primary), Some(secondary)) => {
                    self.scratch.monitor_solo =
                        self.pending_mixer.mix_planar_timed_into_with_monitor(
                            timing,
                            samples,
                            &[primary, secondary],
                            active_video_inputs,
                            &mut self.scratch.mix,
                            &mut self.scratch.monitor,
                            MixerMeterSlices {
                                master: &mut self.scratch.master_meters,
                                inputs: &mut self.scratch.input_meters,
                                monitor: &mut self.scratch.monitor_meters,
                                loudness: Some(&mut self.scratch.input_loudness),
                            },
                            insert,
                        )?;
                }
                (Some(submission), None) | (None, Some(submission)) => {
                    self.scratch.monitor_solo =
                        self.pending_mixer.mix_planar_timed_into_with_monitor(
                            timing,
                            samples,
                            &[submission],
                            active_video_inputs,
                            &mut self.scratch.mix,
                            &mut self.scratch.monitor,
                            MixerMeterSlices {
                                master: &mut self.scratch.master_meters,
                                inputs: &mut self.scratch.input_meters,
                                monitor: &mut self.scratch.monitor_meters,
                                loudness: Some(&mut self.scratch.input_loudness),
                            },
                            insert,
                        )?;
                }
                (None, None) => {
                    self.scratch.monitor_solo =
                        self.pending_mixer.mix_planar_timed_into_with_monitor(
                            timing,
                            samples,
                            &[],
                            active_video_inputs,
                            &mut self.scratch.mix,
                            &mut self.scratch.monitor,
                            MixerMeterSlices {
                                master: &mut self.scratch.master_meters,
                                inputs: &mut self.scratch.input_meters,
                                monitor: &mut self.scratch.monitor_meters,
                                loudness: Some(&mut self.scratch.input_loudness),
                            },
                            insert,
                        )?;
                }
            }
            // A frame without a project renders no aux buses, so their
            // meters must not keep the last project frame's levels.
            for meter in &mut self.scratch.aux_meters {
                *meter = ChannelMeter::default();
            }
        }
        for &(input, render_plan) in &self.scratch.plans {
            self.sources
                .get(&input)
                .and_then(|source| source.synchronizer.as_ref())
                .ok_or(NativeMasterError::DecodeContract { input })?
                .preflight_commit_render(render_plan)?;
        }
        for &(input, render_plan) in &self.scratch.plans {
            self.sources
                .get_mut(&input)
                .and_then(|source| source.synchronizer.as_mut())
                .ok_or(NativeMasterError::DecodeContract { input })?
                .commit_render(render_plan)?;
        }
        // Outputs Fade to Black leaves live (SW-004) record and stream the
        // mix before the fade.
        self.live_audio = if frame.fade_to_black != FadeToBlackFrame::LIVE
            && !frame.fade_to_black_excluded_outputs.is_empty()
        {
            Some(AudioBlock::new(
                timing,
                self.format.sample_rate,
                self.format.channels.clone(),
                self.scratch
                    .mix
                    .iter()
                    .map(|plane| plane[..samples].to_vec())
                    .collect(),
            )?)
        } else {
            None
        };
        // Outputs fading over their own duration (SW-004) hear the mix
        // before the fade, faded along their own trajectory.
        self.override_audio.clear();
        // Outputs that hear an aux bus (AU-002) take it with the fade they
        // would give Master: their own, none while excluded, or Program's.
        if let Some(project) = project {
            let channels = self.format.channels.channels().len();
            for (&output, &bus) in project.output_aux_buses() {
                let fade = frame
                    .fade_to_black_overrides
                    .iter()
                    .find(|(candidate, _)| *candidate == output)
                    .map(|(_, fade)| *fade)
                    .or_else(|| {
                        (!frame.fade_to_black_excluded_outputs.contains(&output))
                            .then_some(frame.fade_to_black)
                    });
                // A mix-minus output hears its own feed, the bus without the
                // excluded strip (AU-002).
                let feed = self
                    .scratch
                    .aux_mix_minus_outputs
                    .iter()
                    .position(|candidate| *candidate == output);
                let source = if let Some(index) = feed {
                    &self.scratch.aux_mix_minus[index * channels..(index + 1) * channels]
                } else {
                    let start = bus.index() * channels;
                    &self.scratch.aux[start..start + channels]
                };
                let mut planes: Vec<Vec<f32>> = source
                    .iter()
                    .map(|plane| plane[..samples].to_vec())
                    .collect();
                if let Some(fade) = fade {
                    apply_fade_to_black_audio(&mut planes, samples, fade);
                }
                self.override_audio.push((
                    output,
                    AudioBlock::new(
                        timing,
                        self.format.sample_rate,
                        self.format.channels.clone(),
                        planes,
                    )?,
                ));
            }
        }
        for &(output, output_fade) in &frame.fade_to_black_overrides {
            if project.is_some_and(|project| project.output_aux_bus(output).is_some()) {
                continue;
            }
            let gain = project.and_then(|project| project.output_audio_gain(output));
            let mut planes = legacy_project_output_planes(&self.scratch.mix, samples, gain);
            apply_fade_to_black_audio(&mut planes, samples, output_fade);
            self.override_audio.push((
                output,
                AudioBlock::new(
                    timing,
                    self.format.sample_rate,
                    self.format.channels.clone(),
                    planes,
                )?,
            ));
        }
        if let Some(project) = project {
            for &output in project.output_ids() {
                if project.output_aux_bus(output).is_some()
                    || frame
                        .fade_to_black_overrides
                        .iter()
                        .any(|(candidate, _)| *candidate == output)
                {
                    continue;
                }
                let Some(gain) = project.output_audio_gain(output).filter(|gain| *gain != 1) else {
                    continue;
                };
                let mut planes =
                    legacy_project_output_planes(&self.scratch.mix, samples, Some(gain));
                if !frame.fade_to_black_excluded_outputs.contains(&output) {
                    apply_fade_to_black_audio(&mut planes, samples, frame.fade_to_black);
                }
                self.override_audio.push((
                    output,
                    AudioBlock::new(
                        timing,
                        self.format.sample_rate,
                        self.format.channels.clone(),
                        planes,
                    )?,
                ));
            }
        }
        self.render_logical_output_audio(frame, timing, samples, project)?;
        apply_fade_to_black_audio(&mut self.scratch.mix, samples, frame.fade_to_black);
        // Master loudness measures what Program carries (AU-005).
        if let Some(meter) = &mut self.scratch.master_loudness {
            meter.process_planes(&self.scratch.mix, samples);
        }
        // Canonical ownership is required by the returned/recorded frame. The
        // diagnostic collecting sink also retains its own bounded clone; these
        // are the only per-frame PCM allocations after reusable scratch render.
        let block = AudioBlock::new(
            timing,
            self.format.sample_rate,
            self.format.channels.clone(),
            self.scratch
                .mix
                .iter()
                .map(|plane| plane[..samples].to_vec())
                .collect(),
        )?;
        if self.collect_output {
            self.sink
                .collect(block.clone())
                .map_err(|_| NativeMasterError::SinkRejected)?;
        }
        let leading = self
            .sources
            .values()
            .filter(|source| !source.explicit_silence)
            .fold(0_u64, |total, source| {
                let end = end_sample.min(source.audio_start_master_sample);
                let start = start_sample.min(end);
                total.saturating_add(end - start)
            });
        self.audio_telemetry.leading_silence_samples = self
            .audio_telemetry
            .leading_silence_samples
            .saturating_add(leading);
        core::mem::swap(&mut self.mixer, &mut self.pending_mixer);
        self.expected_next_frame = self
            .expected_next_frame
            .checked_add(1)
            .ok_or(NativeMasterError::BoundsExceeded)?;
        self.ready_frame = None;
        self.scratch.meter_frame = Some((actual, start_sample, end_sample));
        Ok(block)
    }
}

#[cfg(test)]
impl NativeMasterRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native_media) fn test_master(
        format: AudioFormat,
        frame_rate: FrameRate,
        clock_domain: ClockDomainId,
        mixer: MasterMixer,
        sink: CollectingAudioSink,
        sources: BTreeMap<InputId, NativeAudioSource>,
        limits: NativeAudioLimits,
        scratch: NativeAudioScratch,
    ) -> Self {
        let pending_mixer = mixer.clone();
        Self {
            format,
            frame_rate,
            clock_domain,
            expected_next_frame: 0,
            cadence_origin_frame: 0,
            ready_frame: None,
            mixer,
            pending_mixer,
            sink,
            sources,
            worker: NativeAudioDecodeWorker::spawn(BTreeMap::new()).unwrap(),
            limits,
            scratch,
            audio_telemetry: NativeAudioTelemetry::default(),
            stinger_audio: None,
            collect_output: true,
            failed: false,
            plugin_racks: BTreeMap::new(),
            live_audio: None,
            frozen_inputs: BTreeSet::new(),
            override_audio: Vec::new(),
            logical_output_audio: Vec::new(),
            mix_audio_history: VecDeque::new(),
        }
    }
}
