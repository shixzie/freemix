//! Native CPU audio: limits, errors, sources, mixing, Master runtime, and
//! clip-local Stinger lanes.
//!
//! Extracted mechanically from `native_media.rs`; the root module re-exports
//! the public items so existing paths stay stable.

use std::{error::Error, fmt, num::NonZeroU32};

use fm_codec_ffmpeg::{Adapter, StreamKind};
use fm_compositor::StingerPlanError;
use fm_frame::TimingError;
use fm_plugin_host_api::ReferenceError;
use fm_sim::SinkConfigError;
use fm_switcher::TransitionKind as SwitcherTransitionKind;
use fm_types::InputId;

use super::{NativeResolvedSource, NativeSourceLimits};

mod master;
mod mix;
mod source;
mod stinger;

pub use master::NativeMasterRuntime;
pub use source::{NativeAudioMeters, NativeAudioTelemetry};
pub use stinger::NativeStingerAudioRuntime;

#[cfg(test)]
pub(super) use mix::{
    NativeAudioMixPlan, apply_fade_to_black_audio, native_audio_input_state, native_audio_mix_plan,
    native_input_state, native_project_audio_mix_plan, stinger_insert,
};
pub(super) use mix::{
    legacy_audio_bus_gains, native_aux_bus, native_group_state, native_mixer_group,
    native_solo_mode,
};
#[cfg(test)]
pub(super) use source::{
    NativeAudioCharge, NativeAudioDecodeRequest, NativeAudioDecodeResult, NativeAudioScratch,
    NativeAudioSource, ValidatedAudioPage, absolute_frame_sample_span, commit_audio_page,
    master_audio_interval, normalized_sample_endpoint, output_audio_timing,
    proportional_page_samples, validate_audio_page,
};
#[cfg(test)]
pub(super) use stinger::NativeStingerAudioPlayback;

pub(super) const AUDIO_REFILL_LOW_WATERMARK: usize = 8;
pub(super) const MAX_NATIVE_AUDIO_STRIPS: usize = NativeSourceLimits::DEFAULT_MAX_MEDIA_INPUTS;
/// Five milliseconds at the fixed 48 kHz project Master rate.
pub(super) const LIVE_INPUT_GAIN_RAMP_SAMPLES: usize = 240;

/// Resource bounds for the independent CPU audio runtime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeAudioLimits {
    pub max_blocks_per_source: NonZeroU32,
    pub max_blocks_per_page: NonZeroU32,
    pub max_samples_per_page: usize,
    pub max_retained_blocks: usize,
    pub max_retained_samples: usize,
    pub max_retained_bytes: usize,
    pub max_position_blocks: usize,
    pub max_leading_silence_samples: u64,
    pub sink_blocks: usize,
}

impl Default for NativeAudioLimits {
    fn default() -> Self {
        Self {
            max_blocks_per_source: NonZeroU32::new(32).unwrap_or(NonZeroU32::MIN),
            max_blocks_per_page: NonZeroU32::new(16).unwrap_or(NonZeroU32::MIN),
            max_samples_per_page: 64 * 1024,
            max_retained_blocks: 1024,
            max_retained_samples: 1024 * 1024,
            max_retained_bytes: 32 * 1024 * 1024,
            max_position_blocks: 4_096,
            max_leading_silence_samples: 48_000 * 60,
            sink_blocks: 8,
        }
    }
}

pub(super) fn partition_native_audio_limits(
    limits: NativeAudioLimits,
    has_stinger_audio: bool,
) -> Result<(NativeAudioLimits, NativeAudioLimits), NativeMasterError> {
    if !has_stinger_audio {
        return Ok((limits, limits));
    }
    let ordinary = NativeAudioLimits {
        max_retained_blocks: limits.max_retained_blocks / 2,
        max_retained_samples: limits.max_retained_samples / 2,
        max_retained_bytes: limits.max_retained_bytes / 2,
        ..limits
    };
    let stinger = NativeAudioLimits {
        max_retained_blocks: limits
            .max_retained_blocks
            .checked_sub(ordinary.max_retained_blocks)
            .ok_or(NativeMasterError::InvalidLimits)?,
        max_retained_samples: limits
            .max_retained_samples
            .checked_sub(ordinary.max_retained_samples)
            .ok_or(NativeMasterError::InvalidLimits)?,
        max_retained_bytes: limits
            .max_retained_bytes
            .checked_sub(ordinary.max_retained_bytes)
            .ok_or(NativeMasterError::InvalidLimits)?,
        ..limits
    };
    Ok((ordinary, stinger))
}

pub(super) fn partition_stinger_audio_limits(
    limits: NativeAudioLimits,
    source_count: usize,
) -> Result<NativeAudioLimits, NativeMasterError> {
    if source_count == 0 {
        return Err(NativeMasterError::InvalidLimits);
    }
    Ok(NativeAudioLimits {
        max_retained_blocks: limits.max_retained_blocks / source_count,
        max_retained_samples: limits.max_retained_samples / source_count,
        max_retained_bytes: limits.max_retained_bytes / source_count,
        sink_blocks: 1,
        ..limits
    })
}

pub(super) fn native_source_has_audio(
    adapter: Option<&Adapter>,
    source: &NativeResolvedSource,
) -> Result<bool, NativeMasterError> {
    let NativeResolvedSource::LocalVideo { input, path } = source else {
        return Ok(false);
    };
    let adapter = adapter.ok_or(NativeMasterError::InvalidFormat)?;
    let probe = adapter
        .probe_local(path)
        .map_err(|error| NativeMasterError::Ffmpeg {
            input: *input,
            error,
        })?;
    Ok(probe
        .streams
        .iter()
        .any(|stream| matches!(stream.kind, StreamKind::Audio)))
}

/// Fatal setup, decode-contract, or render failures in native CPU audio.
#[derive(Debug)]
pub enum NativeMasterError {
    Ffmpeg {
        input: InputId,
        error: fm_codec_ffmpeg::Error,
    },
    Audio(fm_audio::AudioError),
    ChannelMapping(fm_audio::ChannelMappingError),
    Synchronizer(fm_audio::AudioSynchronizerError),
    AudioBlock(fm_frame::AudioBlockError),
    Timing(TimingError),
    SinkConfig(SinkConfigError),
    InvalidLimits,
    InvalidFormat,
    InvalidTimeline {
        input: InputId,
    },
    BoundsExceeded,
    WorkerUnavailable,
    WorkerDisconnected,
    WorkerPanicked,
    WorkerQueueFull,
    DecodeContract {
        input: InputId,
    },
    MissingAudioRoute {
        input: InputId,
    },
    MissingAudioTransitionKind,
    MissingStingerConfiguration(fm_switcher::StingerSlotId),
    InvalidStinger(StingerPlanError),
    UnsupportedAudioTransition(SwitcherTransitionKind),
    PluginReference(ReferenceError),
    UnexpectedFrame {
        expected: u64,
        actual: u64,
    },
    FrameNotReady(u64),
    SinkRejected,
    Failed,
}

impl fmt::Display for NativeMasterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ffmpeg { input, error } => {
                write!(
                    formatter,
                    "source {input} native audio decode failed: {error}"
                )
            }
            Self::Audio(error) => write!(formatter, "native Master mix failed: {error}"),
            Self::PluginReference(error) => {
                write!(formatter, "native plugin chain failed: {error}")
            }
            Self::ChannelMapping(error) => {
                write!(formatter, "native audio channel mapping failed: {error}")
            }
            Self::Synchronizer(error) => {
                write!(formatter, "native audio synchronization failed: {error}")
            }
            Self::AudioBlock(error) => write!(formatter, "native audio block failed: {error}"),
            Self::Timing(error) => write!(formatter, "native audio timing failed: {error}"),
            Self::SinkConfig(error) => write!(formatter, "native fake audio sink failed: {error}"),
            Self::InvalidLimits => formatter.write_str("native audio limits are invalid"),
            Self::InvalidFormat => formatter
                .write_str("native audio requires planar F32 with a compatible channel layout"),
            Self::InvalidTimeline { input } => {
                write!(formatter, "source {input} has an invalid audio timeline")
            }
            Self::BoundsExceeded => {
                formatter.write_str("native audio retained resource bounds were exceeded")
            }
            Self::WorkerUnavailable => {
                formatter.write_str("native audio decode worker could not be started")
            }
            Self::WorkerDisconnected => {
                formatter.write_str("native audio decode worker disconnected")
            }
            Self::WorkerPanicked => formatter.write_str("native audio decode worker panicked"),
            Self::WorkerQueueFull => {
                formatter.write_str("native audio decode worker queue is unexpectedly full")
            }
            Self::DecodeContract { input } => {
                write!(
                    formatter,
                    "source {input} violated the native audio decode contract"
                )
            }
            Self::MissingAudioRoute { input } => {
                write!(formatter, "input {input} has no native project audio route")
            }
            Self::MissingAudioTransitionKind => {
                formatter.write_str("native audio transition kind is missing")
            }
            Self::MissingStingerConfiguration(slot) => {
                write!(
                    formatter,
                    "native project has no audio configuration for Stinger slot {}",
                    slot.number()
                )
            }
            Self::InvalidStinger(error) => {
                write!(formatter, "native Stinger audio plan is invalid: {error}")
            }
            Self::UnsupportedAudioTransition(kind) => {
                write!(
                    formatter,
                    "native audio transition {kind:?} is not supported"
                )
            }
            Self::UnexpectedFrame { expected, actual } => write!(
                formatter,
                "native audio expected frame {expected}, received {actual}"
            ),
            Self::FrameNotReady(frame) => {
                write!(
                    formatter,
                    "native audio frame {frame} was not serviced before render"
                )
            }
            Self::SinkRejected => formatter.write_str("native fake audio sink rejected a block"),
            Self::Failed => formatter.write_str("native audio runtime previously failed"),
        }
    }
}

impl Error for NativeMasterError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Ffmpeg { error, .. } => Some(error),
            Self::Audio(error) => Some(error),
            Self::ChannelMapping(error) => Some(error),
            Self::Synchronizer(error) => Some(error),
            Self::AudioBlock(error) => Some(error),
            Self::Timing(error) => Some(error),
            Self::SinkConfig(error) => Some(error),
            Self::InvalidStinger(error) => Some(error),
            _ => None,
        }
    }
}

impl From<fm_audio::AudioError> for NativeMasterError {
    fn from(value: fm_audio::AudioError) -> Self {
        Self::Audio(value)
    }
}

impl From<fm_audio::ChannelMappingError> for NativeMasterError {
    fn from(value: fm_audio::ChannelMappingError) -> Self {
        Self::ChannelMapping(value)
    }
}

impl From<fm_audio::AudioSynchronizerError> for NativeMasterError {
    fn from(value: fm_audio::AudioSynchronizerError) -> Self {
        Self::Synchronizer(value)
    }
}

impl From<fm_frame::AudioBlockError> for NativeMasterError {
    fn from(value: fm_frame::AudioBlockError) -> Self {
        Self::AudioBlock(value)
    }
}

impl From<TimingError> for NativeMasterError {
    fn from(value: TimingError) -> Self {
        Self::Timing(value)
    }
}

impl From<SinkConfigError> for NativeMasterError {
    fn from(value: SinkConfigError) -> Self {
        Self::SinkConfig(value)
    }
}
