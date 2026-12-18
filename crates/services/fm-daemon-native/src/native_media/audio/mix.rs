//! Native audio mix plans, legacy project bus/output gains, mixer-state
//! translation, strip mixing, and clip-local Stinger insertion.

use std::collections::{BTreeMap, VecDeque};

use fm_audio::{
    AuxBusOutput, Balance, BusSend, GroupState, InputState, MasterBusInsert, MasterMixer, MixBus,
    MixerGroup, MixerMeterSlices, Pan, PlanarAudioSource, SoloMode, SourceGain,
};
use fm_compositor::StingerFramePlan;
use fm_frame::{AudioBlock, MediaTiming};
use fm_model::{InputAudioStripState, Project, StingerAudioPolicy as ModelStingerAudioPolicy};
use fm_switcher::{FadeToBlackFrame, ProgramFrame, TransitionKind as SwitcherTransitionKind};
use fm_types::{AudioFormat, BusId, InputId};

use super::super::{NativeAudioRoute, NativeProjectPlan};
use super::source::NativeAudioSource;
use super::{MAX_NATIVE_AUDIO_STRIPS, NativeMasterError};

/// The Master bus insert a stinger's clip-local audio makes under `policy`:
/// nothing while muted, the clip (or silence while it has no audio)
/// replacing Program for `StingerOnly`, and the clip added to Program for
/// `MixWithProgram`. The insert passes the Master chain, clipping, and the
/// Master meters with the strips (AU-005).
pub(in crate::native_media) fn stinger_insert<'a>(
    policy: ModelStingerAudioPolicy,
    clip: Option<&'a AudioBlock>,
    silence: &'a [Vec<f32>],
    samples: usize,
    format: &AudioFormat,
) -> Result<Option<MasterBusInsert<'a>>, NativeMasterError> {
    if let Some(clip) = clip
        && (clip.sample_rate() != format.sample_rate
            || clip.channel_layout() != &format.channels
            || clip.sample_count() != samples)
    {
        return Err(NativeMasterError::InvalidFormat);
    }
    Ok(match (policy, clip) {
        (ModelStingerAudioPolicy::Muted, _) | (ModelStingerAudioPolicy::MixWithProgram, None) => {
            None
        }
        (ModelStingerAudioPolicy::StingerOnly, None) => Some(MasterBusInsert {
            planes: silence,
            replace: true,
        }),
        (ModelStingerAudioPolicy::StingerOnly, Some(clip)) => Some(MasterBusInsert {
            planes: clip.planes(),
            replace: true,
        }),
        (ModelStingerAudioPolicy::MixWithProgram, Some(clip)) => Some(MasterBusInsert {
            planes: clip.planes(),
            replace: false,
        }),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) struct NativeAudioMixPlan {
    pub(in crate::native_media) primary: InputId,
    pub(in crate::native_media) primary_gain: SourceGain,
    pub(in crate::native_media) secondary: Option<(InputId, SourceGain)>,
}

/// Computes each legacy project audio bus's Program gain through its send
/// graph. A root bus (no incoming send) carries Program at unity; each send
/// adds its source bus's gain into the destination. Invalid cycles simply
/// yield no gain for the unresolved buses.
pub(in crate::native_media) fn legacy_audio_bus_gains(project: &Project) -> BTreeMap<BusId, u64> {
    let mut incoming: BTreeMap<BusId, usize> = project
        .audio_buses()
        .iter()
        .map(|bus| (bus.id, 0))
        .collect();
    let mut outgoing: BTreeMap<BusId, Vec<BusId>> = BTreeMap::new();
    for bus in project.audio_buses() {
        let destinations = outgoing.entry(bus.id).or_default();
        for send in &bus.sends {
            if let Some(count) = incoming.get_mut(&send.destination) {
                *count += 1;
                destinations.push(send.destination);
            }
        }
    }
    let mut queue: VecDeque<BusId> = incoming
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(bus, _)| *bus)
        .collect();
    let mut gains: BTreeMap<BusId, u64> = queue.iter().map(|bus| (*bus, 1)).collect();
    while let Some(bus) = queue.pop_front() {
        let gain = gains.get(&bus).copied().unwrap_or(0);
        let Some(destinations) = outgoing.get(&bus) else {
            continue;
        };
        for destination in destinations {
            let entry = gains.entry(*destination).or_insert(0);
            *entry = entry.saturating_add(gain);
            if let Some(count) = incoming.get_mut(destination) {
                *count -= 1;
                if *count == 0 {
                    queue.push_back(*destination);
                }
            }
        }
    }
    gains
}

/// Copies the pre-fade Program planes scaled by a project output's legacy
/// `audio_source` bus gain. `None` or unity keeps Program unchanged.
#[allow(clippy::cast_precision_loss)]
pub(super) fn legacy_project_output_planes(
    program: &[Vec<f32>],
    samples: usize,
    gain: Option<u64>,
) -> Vec<Vec<f32>> {
    let gain = gain.unwrap_or(1) as f32;
    program
        .iter()
        .map(|plane| {
            plane[..samples]
                .iter()
                .map(|sample| sample * gain)
                .collect()
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn mix_project_audio_strips(
    mixer: &mut MasterMixer,
    timing: MediaTiming,
    samples: usize,
    project: &NativeProjectPlan,
    program: NativeAudioMixPlan,
    active_video_inputs: &[InputId],
    sources: &BTreeMap<InputId, NativeAudioSource>,
    rendered: &BTreeMap<InputId, Vec<Vec<f32>>>,
    (output, monitor): (&mut [Vec<f32>], &mut [Vec<f32>]),
    sample_rate: fm_types::SampleRate,
    master_layout: &fm_types::ChannelLayout,
    meters: MixerMeterSlices<'_>,
    insert: Option<MasterBusInsert<'_>>,
    aux: AuxBusOutput<'_>,
) -> Result<bool, NativeMasterError> {
    let mut first = None;
    for (&logical, route) in project.audio_routes() {
        let NativeAudioRoute::Leaf(physical) = *route else {
            continue;
        };
        first = planar_audio_submission(
            logical,
            physical,
            logical_source_gain(program, logical),
            samples,
            sample_rate,
            master_layout,
            sources,
            rendered,
        )?;
        if first.is_some() {
            break;
        }
    }
    let Some(first) = first else {
        return Ok(mixer.mix_planar_timed_into_with_aux(
            timing,
            samples,
            &[],
            active_video_inputs,
            (output, monitor),
            meters,
            insert,
            Some(aux),
        )?);
    };

    let mut submissions = [first; MAX_NATIVE_AUDIO_STRIPS];
    let mut submission_count = 0;
    for (&logical, route) in project.audio_routes() {
        let NativeAudioRoute::Leaf(physical) = *route else {
            continue;
        };
        let Some(submission) = planar_audio_submission(
            logical,
            physical,
            logical_source_gain(program, logical),
            samples,
            sample_rate,
            master_layout,
            sources,
            rendered,
        )?
        else {
            continue;
        };
        let slot = submissions
            .get_mut(submission_count)
            .ok_or(NativeMasterError::BoundsExceeded)?;
        *slot = submission;
        submission_count += 1;
    }
    Ok(mixer.mix_planar_timed_into_with_aux(
        timing,
        samples,
        &submissions[..submission_count],
        active_video_inputs,
        (output, monitor),
        meters,
        insert,
        Some(aux),
    )?)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn planar_audio_submission<'a>(
    logical: InputId,
    physical: InputId,
    source_gain: SourceGain,
    samples: usize,
    sample_rate: fm_types::SampleRate,
    master_layout: &'a fm_types::ChannelLayout,
    sources: &'a BTreeMap<InputId, NativeAudioSource>,
    rendered: &'a BTreeMap<InputId, Vec<Vec<f32>>>,
) -> Result<Option<PlanarAudioSource<'a>>, NativeMasterError> {
    let source = sources
        .get(&physical)
        .ok_or(NativeMasterError::DecodeContract { input: physical })?;
    if source.explicit_silence {
        return Ok(None);
    }
    let channel_layout = match (&source.synchronizer, &source.pushed) {
        (Some(synchronizer), _) => synchronizer.channel_layout(),
        (None, Some(_)) => master_layout,
        (None, None) => return Err(NativeMasterError::DecodeContract { input: physical }),
    };
    let planes = rendered
        .get(&physical)
        .ok_or(NativeMasterError::DecodeContract { input: physical })?;
    Ok(Some(PlanarAudioSource {
        input: logical,
        sample_rate,
        channel_layout,
        planes,
        samples,
        source_gain,
    }))
}

fn logical_source_gain(program: NativeAudioMixPlan, input: InputId) -> SourceGain {
    if input == program.primary {
        program.primary_gain
    } else {
        program
            .secondary
            .filter(|(secondary, _)| *secondary == input)
            .map_or(SourceGain::UNITY, |(_, gain)| gain)
    }
}

pub(in crate::native_media) fn native_input_state(
    project: &NativeProjectPlan,
    input: InputId,
) -> Result<InputState, NativeMasterError> {
    let state = project
        .audio_strip(input)
        .ok_or(NativeMasterError::MissingAudioRoute { input })?;
    let mut state = native_audio_input_state(state)?;
    state.group = project.audio_group(input).map(native_mixer_group);
    Ok(state)
}

/// A bounded millidB fader as a mixer gain.
fn native_gain(milli_db: i32) -> Result<fm_audio::Gain, NativeMasterError> {
    // The model bounds every fader well inside `i16` decibels; a value
    // outside it clamps rather than panicking.
    let whole_db =
        i16::try_from(milli_db / 1_000).unwrap_or(if milli_db < 0 { i16::MIN } else { i16::MAX });
    let fractional_milli_db = i16::try_from(milli_db % 1_000).unwrap_or(if milli_db % 1_000 < 0 {
        i16::MIN
    } else {
        i16::MAX
    });
    Ok(fm_audio::Gain::from_db(
        f32::from(whole_db) + f32::from(fractional_milli_db) / 1_000.0,
    )?)
}

pub(in crate::native_media) const fn native_mixer_group(
    group: fm_model::AudioGroupNumber,
) -> MixerGroup {
    MixerGroup::ALL[group.index()]
}

/// The mixer solo mode for a model solo mode (AU-001).
pub(in crate::native_media) const fn native_solo_mode(mode: fm_model::AudioSoloMode) -> SoloMode {
    match mode {
        fm_model::AudioSoloMode::InPlace => SoloMode::InPlace,
        fm_model::AudioSoloMode::Pfl => SoloMode::Pfl,
        fm_model::AudioSoloMode::Afl => SoloMode::Afl,
    }
}

/// The mixer bus for aux bus `bus` (AU-002).
pub(in crate::native_media) fn native_aux_bus(bus: fm_model::AuxBusNumber) -> MixBus {
    // Aux buses are A-G, mixer buses 1-7; Master (0) is the fallback for a
    // value the model cannot produce.
    MixBus::from_index(usize::from(bus.get())).unwrap_or(MixBus::Master)
}

/// Routes `input`'s strip to Master and each aux bus as its sends say, with
/// each send's own level and pre- or post-fader tap (AU-002, schema 92).
pub(super) fn apply_strip_sends(
    mixer: &mut MasterMixer,
    input: InputId,
    sends: fm_model::AudioSends,
) -> Result<(), NativeMasterError> {
    mixer.set_master_send(input, sends.master())?;
    for bus in fm_model::AuxBusNumber::ALL {
        mixer.set_aux_send(input, native_aux_bus(bus), native_bus_send(sends.aux(bus))?)?;
    }
    Ok(())
}

/// The mixer send for one persisted send.
fn native_bus_send(send: fm_model::BusSendState) -> Result<BusSend, NativeMasterError> {
    Ok(BusSend {
        enabled: send.enabled,
        level: native_gain(send.level_millidb)?,
        tap: match send.tap {
            fm_model::SendTap::PreFader => fm_audio::SendTap::PreFader,
            fm_model::SendTap::PostFader => fm_audio::SendTap::PostFader,
        },
    })
}

pub(in crate::native_media) fn native_group_state(
    gain_millidb: i32,
    muted: bool,
) -> Result<GroupState, NativeMasterError> {
    Ok(GroupState {
        gain: native_gain(gain_millidb)?,
        muted,
    })
}

/// A strip's mixer state without its group, which the project plan keeps.
pub(in crate::native_media) fn native_audio_input_state(
    state: InputAudioStripState,
) -> Result<InputState, NativeMasterError> {
    Ok(InputState {
        gain: native_gain(state.gain.get())?,
        balance: Balance::from_basis_points(state.balance.get())
            .ok_or(NativeMasterError::InvalidFormat)?,
        pan: Pan::from_basis_points(state.pan.get()).ok_or(NativeMasterError::InvalidFormat)?,
        group: None,
        muted: state.muted,
        soloed: state.soloed,
        follow_video: state.follow_video,
    })
}

pub(super) fn native_input_delay(
    project: &NativeProjectPlan,
    input: InputId,
) -> Result<usize, NativeMasterError> {
    let state = project
        .audio_strip(input)
        .ok_or(NativeMasterError::MissingAudioRoute { input })?;
    usize::try_from(state.delay_samples.get()).map_err(|_| NativeMasterError::BoundsExceeded)
}

pub(in crate::native_media) fn native_audio_mix_plan(
    program: ProgramFrame,
) -> Result<NativeAudioMixPlan, NativeMasterError> {
    let Some(secondary) = program.secondary else {
        return Ok(NativeAudioMixPlan {
            primary: program.primary,
            primary_gain: SourceGain::UNITY,
            secondary: None,
        });
    };
    if secondary == program.primary {
        return Ok(NativeAudioMixPlan {
            primary: program.primary,
            primary_gain: SourceGain::UNITY,
            secondary: None,
        });
    }
    match program.transition_kind {
        // Every mix crossfades audio linearly; only a Stinger has its own
        // audio policy.
        Some(kind @ SwitcherTransitionKind::Stinger(_)) => {
            Err(NativeMasterError::UnsupportedAudioTransition(kind))
        }
        Some(_) => sample_linear_audio_mix_plan(program, secondary),
        None => Err(NativeMasterError::MissingAudioTransitionKind),
    }
}

pub(in crate::native_media) fn native_project_audio_mix_plan(
    project: &NativeProjectPlan,
    program: ProgramFrame,
) -> Result<NativeAudioMixPlan, NativeMasterError> {
    let Some(SwitcherTransitionKind::Stinger(slot)) = program.transition_kind else {
        return native_audio_mix_plan(program);
    };
    let preview = program
        .secondary
        .filter(|preview| *preview != program.primary)
        .ok_or(NativeMasterError::MissingAudioTransitionKind)?;
    let config = project
        .stinger(slot)
        .ok_or(NativeMasterError::MissingStingerConfiguration(slot))?;
    let frame = StingerFramePlan::compile(
        program.mix_numerator,
        program.mix_denominator,
        config.cut_point_frames,
    )
    .map_err(NativeMasterError::InvalidStinger)?;
    let base = match frame.base() {
        fm_compositor::StingerBase::Program => program.primary,
        fm_compositor::StingerBase::Preview => preview,
    };
    Ok(NativeAudioMixPlan {
        primary: base,
        primary_gain: SourceGain::UNITY,
        secondary: None,
    })
}

fn sample_linear_audio_mix_plan(
    program: ProgramFrame,
    secondary: InputId,
) -> Result<NativeAudioMixPlan, NativeMasterError> {
    let secondary_gain = SourceGain::new(
        program.mix_start_numerator,
        program.mix_end_numerator,
        program.mix_denominator,
    )?;
    let primary_gain = SourceGain::new(
        program.mix_denominator - program.mix_start_numerator,
        program.mix_denominator - program.mix_end_numerator,
        program.mix_denominator,
    )?;
    Ok(NativeAudioMixPlan {
        primary: program.primary,
        primary_gain,
        secondary: Some((secondary, secondary_gain)),
    })
}

#[allow(clippy::cast_possible_truncation)]
pub(in crate::native_media) fn apply_fade_to_black_audio(
    planes: &mut [Vec<f32>],
    samples: usize,
    frame: FadeToBlackFrame,
) {
    let denominator = f64::from(frame.interval_start().denominator());
    let start =
        f64::from(frame.interval_start().denominator() - frame.interval_start().numerator())
            / denominator;
    let end = f64::from(frame.interval_end().denominator() - frame.interval_end().numerator())
        / f64::from(frame.interval_end().denominator());
    let steps = f64::from(u32::try_from(samples).unwrap_or(u32::MAX));
    for plane in planes {
        for (sample, value) in plane[..samples].iter_mut().enumerate() {
            let step = f64::from(u32::try_from(sample + 1).unwrap_or(u32::MAX));
            let gain = start + (end - start) * (step / steps);
            *value *= gain as f32;
        }
    }
}
