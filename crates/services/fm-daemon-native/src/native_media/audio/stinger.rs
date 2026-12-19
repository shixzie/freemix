//! Clip-local Stinger audio trigger, playback, and preflight runtime.

use std::collections::{BTreeMap, BTreeSet};

use fm_codec_ffmpeg::Adapter;
use fm_compositor::StingerFramePlan;
use fm_engine::FrameResult;
use fm_frame::{AudioBlock, ClockDomainId};
use fm_model::StingerAudioPolicy as ModelStingerAudioPolicy;
use fm_switcher::{FadeToBlackFrame, ProgramFrame, TransitionKind as SwitcherTransitionKind};
use fm_types::{AudioFormat, FrameRate, InputId};

use super::super::{NativeProjectPlan, NativeResolvedSource};
use super::master::NativeMasterRuntime;
use super::mix::{native_input_delay, native_input_state};
use super::{
    NativeAudioLimits, NativeMasterError, native_source_has_audio, partition_native_audio_limits,
    partition_stinger_audio_limits,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) struct NativeStingerAudioTrigger {
    pub(in crate::native_media) slot: fm_switcher::StingerSlotId,
    pub(in crate::native_media) media: InputId,
    pub(in crate::native_media) cadence_origin_frame: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native_media) struct NativeStingerAudioRequest {
    pub(in crate::native_media) trigger: NativeStingerAudioTrigger,
    pub(in crate::native_media) frame_index: u32,
    pub(in crate::native_media) policy: ModelStingerAudioPolicy,
}

pub(in crate::native_media) struct NativeStingerAudioPlayback {
    pub(in crate::native_media) masters: BTreeMap<InputId, Box<NativeMasterRuntime>>,
    pub(in crate::native_media) silent_inputs: BTreeSet<InputId>,
    pub(in crate::native_media) active_trigger: Option<NativeStingerAudioTrigger>,
    pub(in crate::native_media) ready: Option<NativeStingerAudioRequest>,
}

/// A transactionally preflighted replacement for the independent Stinger
/// audio lanes owned by [`NativeMasterRuntime`].
pub struct NativeStingerAudioRuntime {
    pub(in crate::native_media) playback: Option<NativeStingerAudioPlayback>,
}

impl NativeStingerAudioRuntime {
    /// Preflights only the clip-local audio lanes for one complete desired
    /// Stinger projection. No ordinary show cursor or mixer is opened.
    ///
    /// # Errors
    ///
    /// Returns the same bounded probe/decode/setup failures as native Master
    /// startup.
    #[allow(clippy::too_many_arguments)]
    pub fn preflight_project_local_blocking(
        adapter: Option<&Adapter>,
        resolved: &[NativeResolvedSource],
        project: &NativeProjectPlan,
        format: &AudioFormat,
        frame_rate: FrameRate,
        clock_domain: ClockDomainId,
        limits: NativeAudioLimits,
    ) -> Result<Self, NativeMasterError> {
        let requested_stinger_inputs = project
            .stingers
            .values()
            .filter(|config| {
                config.preload && config.audio_policy != ModelStingerAudioPolicy::Muted
            })
            .map(|config| config.media_input)
            .collect::<BTreeSet<_>>();
        let mut stinger_inputs = BTreeSet::new();
        let mut silent_stinger_inputs = BTreeSet::new();
        for &input in &requested_stinger_inputs {
            let source = resolved
                .iter()
                .find(|source| source.input() == input)
                .ok_or(NativeMasterError::MissingAudioRoute { input })?;
            if native_source_has_audio(adapter, source)? {
                stinger_inputs.insert(input);
            } else {
                silent_stinger_inputs.insert(input);
            }
        }
        let (_, stinger_limits) = partition_native_audio_limits(limits, true)?;
        let mut playback = None;
        if !requested_stinger_inputs.is_empty() {
            let per_source_limits = (!stinger_inputs.is_empty())
                .then(|| partition_stinger_audio_limits(stinger_limits, stinger_inputs.len()))
                .transpose()?;
            let mut masters = BTreeMap::new();
            for input in stinger_inputs {
                let stinger_source = resolved
                    .iter()
                    .find(|source| source.input() == input)
                    .cloned()
                    .ok_or(NativeMasterError::MissingAudioRoute { input })?;
                let mut stinger_master =
                    NativeMasterRuntime::preflight_local_blocking_with_decoder_retention(
                        adapter,
                        &[stinger_source],
                        format.clone(),
                        frame_rate,
                        clock_domain,
                        0,
                        per_source_limits.ok_or(NativeMasterError::InvalidLimits)?,
                        true,
                    )?;
                if stinger_master.mixer.input_state(input).is_none() {
                    continue;
                }
                let state = native_input_state(project, input)?;
                let delay = native_input_delay(project, input)?;
                for (group, group_state) in project.native_group_states()? {
                    stinger_master
                        .mixer
                        .set_group_state(group, group_state, 0)?;
                    stinger_master
                        .pending_mixer
                        .set_group_state(group, group_state, 0)?;
                }
                project.apply_group_topology(&mut stinger_master.mixer)?;
                project.apply_group_topology(&mut stinger_master.pending_mixer)?;
                // The clip's strip chain, not the Master's (AU-005).
                project.apply_audio_dsp(&mut stinger_master.mixer, false)?;
                project.apply_audio_dsp(&mut stinger_master.pending_mixer, false)?;
                stinger_master
                    .mixer
                    .set_input_delay(input, delay)
                    .map_err(|_| NativeMasterError::BoundsExceeded)?;
                stinger_master
                    .pending_mixer
                    .set_input_delay(input, delay)
                    .map_err(|_| NativeMasterError::BoundsExceeded)?;
                stinger_master.mixer.set_input_state(input, state, 0)?;
                stinger_master
                    .pending_mixer
                    .set_input_state(input, state, 0)?;
                stinger_master.collect_output = false;
                masters.insert(input, Box::new(stinger_master));
            }
            playback = Some(NativeStingerAudioPlayback {
                masters,
                silent_inputs: silent_stinger_inputs,
                active_trigger: None,
                ready: None,
            });
        }
        Ok(Self { playback })
    }
}

impl NativeStingerAudioPlayback {
    pub(super) fn service(
        &mut self,
        frame: &FrameResult,
        project: &NativeProjectPlan,
    ) -> Result<bool, NativeMasterError> {
        let Some(request) = stinger_audio_request(project, frame)? else {
            self.ready = None;
            return Ok(true);
        };
        if request.policy == ModelStingerAudioPolicy::Muted {
            self.active_trigger = Some(request.trigger);
            self.ready = Some(request);
            return Ok(true);
        }
        let silent = self.silent_inputs.contains(&request.trigger.media);
        match self.active_trigger {
            None if !silent => {
                self.master_mut(request.trigger.media)?.cadence_origin_frame =
                    request.trigger.cadence_origin_frame;
            }
            Some(active) if active != request.trigger && !silent => {
                self.master_mut(request.trigger.media)?
                    .restart_clip_at(request.trigger.cadence_origin_frame)?;
            }
            None | Some(_) => {}
        }
        self.active_trigger = Some(request.trigger);
        if silent {
            self.ready = Some(request);
            return Ok(true);
        }
        let master = self.master_mut(request.trigger.media)?;
        if master.expected_next_frame != u64::from(request.frame_index) {
            return Err(NativeMasterError::UnexpectedFrame {
                expected: master.expected_next_frame,
                actual: u64::from(request.frame_index),
            });
        }
        let covered = master.service_next_frame()?;
        self.ready = covered.then_some(request);
        Ok(covered)
    }

    pub(super) fn render(
        &mut self,
        frame: &FrameResult,
        project: &NativeProjectPlan,
    ) -> Result<Option<(NativeStingerAudioRequest, Option<AudioBlock>)>, NativeMasterError> {
        let Some(request) = stinger_audio_request(project, frame)? else {
            self.ready = None;
            return Ok(None);
        };
        if self.ready != Some(request) {
            return Err(NativeMasterError::FrameNotReady(frame.frame.get()));
        }
        self.ready = None;
        if request.policy == ModelStingerAudioPolicy::Muted {
            return Ok(None);
        }
        if self.silent_inputs.contains(&request.trigger.media) {
            return Ok(Some((request, None)));
        }
        let mut local = frame.clone();
        local.frame = fm_scheduler::FrameNumber::new(u64::from(request.frame_index));
        local.program = ProgramFrame {
            primary: request.trigger.media,
            secondary: None,
            transition_kind: None,
            mix_numerator: 0,
            mix_denominator: 1,
            mix_start_numerator: 0,
            mix_end_numerator: 0,
        };
        local.fade_to_black = FadeToBlackFrame::LIVE;
        local.events.clear();
        let block = self
            .master_mut(request.trigger.media)?
            .render_frame_audio(&local)?;
        Ok(Some((request, Some(block))))
    }

    fn master_mut(
        &mut self,
        input: InputId,
    ) -> Result<&mut NativeMasterRuntime, NativeMasterError> {
        self.masters
            .get_mut(&input)
            .map(Box::as_mut)
            .ok_or(NativeMasterError::MissingAudioRoute { input })
    }
}

pub(super) fn stinger_audio_request(
    project: &NativeProjectPlan,
    frame: &FrameResult,
) -> Result<Option<NativeStingerAudioRequest>, NativeMasterError> {
    let program = frame
        .secondary_mixes
        .main_program_frame()
        .unwrap_or(frame.program);
    let Some(SwitcherTransitionKind::Stinger(slot)) = program.transition_kind else {
        return Ok(None);
    };
    // A manual Stinger scrubs its picture; its clip audio, which plays only
    // forward at the frame rate, stays silent (SW-004).
    if frame.manual_transition {
        return Ok(None);
    }
    let config = project
        .stinger(slot)
        .ok_or(NativeMasterError::MissingStingerConfiguration(slot))?;
    StingerFramePlan::compile(
        program.mix_numerator,
        program.mix_denominator,
        config.cut_point_frames,
    )
    .map_err(NativeMasterError::InvalidStinger)?;
    Ok(Some(NativeStingerAudioRequest {
        trigger: NativeStingerAudioTrigger {
            slot,
            media: config.media_input,
            cadence_origin_frame: frame
                .frame
                .get()
                .checked_sub(u64::from(program.mix_numerator))
                .ok_or(NativeMasterError::BoundsExceeded)?,
        },
        frame_index: program.mix_numerator,
        policy: config.audio_policy,
    }))
}
