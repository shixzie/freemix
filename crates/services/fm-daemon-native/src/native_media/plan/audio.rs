//! Audio planning state owned by `NativeProjectPlan`.
//!
//! Extracted from `plan/mod.rs`: `NativeProjectPlan` owns one
//! [`AudioPlanState`] and delegates its audio accessors and mutators here.

use std::collections::{BTreeMap, BTreeSet};

use fm_audio::{GroupState, MasterMixer, MixBus, MixerGroup};
use fm_model::{InputAudioStripState, InputKind, Project};
use fm_types::{BusId, InputId, OutputId};

use super::super::audio::{
    NativeMasterError, legacy_audio_bus_gains, native_aux_bus, native_group_state,
    native_mixer_group, native_solo_mode,
};
use super::{NativeAudioRoute, NativeProjectPlanError};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct AudioPlanState {
    audio_routes: BTreeMap<InputId, NativeAudioRoute>,
    audio_strips: BTreeMap<InputId, InputAudioStripState>,
    /// Every strip's group membership (AU-001).
    audio_groups: BTreeMap<InputId, fm_model::AudioGroupNumber>,
    /// Every group's fader (millidB) and mute, group 1 first (AU-001).
    audio_group_levels: [(i32, bool); fm_model::AUDIO_GROUP_COUNT],
    /// Every group's solo, group 1 first (AU-001).
    audio_group_solos: [bool; fm_model::AUDIO_GROUP_COUNT],
    /// Every group's parent group, group 1 first (AU-001).
    audio_group_parents: [Option<fm_model::AudioGroupNumber>; fm_model::AUDIO_GROUP_COUNT],
    /// How a soloed strip is heard (AU-001).
    audio_solo_mode: fm_model::AudioSoloMode,
    /// Each legacy project audio bus's Program gain through its send graph
    /// (SW-012/IN-023): a root bus carries Program once and each send adds
    /// its source bus's gain into the destination.
    audio_bus_gains: BTreeMap<BusId, u64>,
    /// Each project output's Program gain when its legacy `audio_source` bus
    /// exists in the project bus graph. An output without an entry falls back
    /// to Program.
    output_audio_gains: BTreeMap<OutputId, u64>,
    /// Every aux bus's fader (millidB) and mute, bus A first (AU-002).
    aux_bus_levels: [(i32, bool); fm_model::AUX_BUS_COUNT],
    /// The outputs that hear an aux bus instead of Master (AU-002).
    output_aux_buses: BTreeMap<OutputId, fm_model::AuxBusNumber>,
    /// The input each output's aux feed leaves out (AU-002 mix-minus).
    output_mix_minus: BTreeMap<OutputId, InputId>,
    /// Every aux bus's non-default DSP chain, bus A first (AU-002).
    aux_bus_dsp: [Option<fm_types::strip_dsp::StripDsp>; fm_model::AUX_BUS_COUNT],
    /// Every strip's non-default DSP chain (AU-005).
    audio_dsp: BTreeMap<InputId, fm_types::strip_dsp::StripDsp>,
    /// The Master bus DSP chain (AU-005).
    master_audio_dsp: fm_types::strip_dsp::StripDsp,
}

impl AudioPlanState {
    pub(super) fn from_project(project: &Project) -> Result<Self, NativeProjectPlanError> {
        let inputs = project
            .inputs()
            .iter()
            .map(|input| (input.id, input))
            .collect::<BTreeMap<_, _>>();
        let mut audio_routes = BTreeMap::new();
        for input in project.inputs() {
            let mut visiting = BTreeSet::new();
            let route = resolve_audio_route(input.id, &inputs, &mut audio_routes, &mut visiting)?;
            audio_routes.insert(input.id, route);
        }
        let audio_bus_gains = legacy_audio_bus_gains(project);
        let output_audio_gains = project
            .outputs()
            .iter()
            .filter_map(|output| {
                audio_bus_gains
                    .get(&output.audio_source)
                    .copied()
                    .map(|gain| (output.id, gain))
            })
            .collect();
        Ok(Self {
            audio_routes,
            audio_strips: project
                .input_audio_strips()
                .iter()
                .map(|strip| (strip.input, strip.state))
                .collect(),
            audio_groups: project
                .input_audio_strips()
                .iter()
                .filter_map(|strip| strip.group.map(|group| (strip.input, group)))
                .collect(),
            audio_group_levels: fm_model::AudioGroupNumber::ALL.map(|group| {
                let level = project.audio_groups().get(group);
                (level.gain.get(), level.muted)
            }),
            audio_group_solos: fm_model::AudioGroupNumber::ALL
                .map(|group| project.audio_groups().get(group).soloed),
            audio_group_parents: fm_model::AudioGroupNumber::ALL
                .map(|group| project.audio_groups().get(group).parent),
            audio_solo_mode: project.audio_solo_mode(),
            audio_bus_gains,
            output_audio_gains,
            aux_bus_levels: fm_model::AuxBusNumber::ALL.map(|bus| {
                let level = project.aux_buses().get(bus);
                (level.gain.get(), level.muted)
            }),
            output_aux_buses: project.output_aux_buses().clone(),
            output_mix_minus: project.output_mix_minus().clone(),
            aux_bus_dsp: fm_model::AuxBusNumber::ALL.map(|bus| {
                let dsp = project.aux_buses().get(bus).dsp;
                (!dsp.is_default()).then_some(dsp)
            }),
            audio_dsp: project
                .input_audio_strips()
                .iter()
                .filter(|strip| !strip.dsp.is_default())
                .map(|strip| (strip.input, strip.dsp))
                .collect(),
            master_audio_dsp: *project.master_audio_dsp(),
        })
    }

    pub(super) fn audio_routes(&self) -> &BTreeMap<InputId, NativeAudioRoute> {
        &self.audio_routes
    }

    pub(super) fn audio_strips(&self) -> &BTreeMap<InputId, InputAudioStripState> {
        &self.audio_strips
    }

    pub(super) fn output_aux_buses(&self) -> &BTreeMap<OutputId, fm_model::AuxBusNumber> {
        &self.output_aux_buses
    }

    #[cfg(test)]
    pub(super) fn audio_strips_mut(&mut self) -> &mut BTreeMap<InputId, InputAudioStripState> {
        &mut self.audio_strips
    }

    pub(super) fn input_count(&self) -> usize {
        self.audio_routes.len()
    }

    pub(super) fn audio_route(&self, input: InputId) -> Option<NativeAudioRoute> {
        self.audio_routes.get(&input).copied()
    }

    pub(super) fn audio_bus_gain(&self, bus: BusId) -> u64 {
        self.audio_bus_gains.get(&bus).copied().unwrap_or(0)
    }

    pub(super) fn output_audio_gain(&self, output: OutputId) -> Option<u64> {
        self.output_audio_gains.get(&output).copied()
    }

    pub(super) fn audio_strip(&self, input: InputId) -> Option<InputAudioStripState> {
        self.audio_strips.get(&input).copied()
    }

    pub(super) fn audio_group(&self, input: InputId) -> Option<fm_model::AudioGroupNumber> {
        self.audio_groups.get(&input).copied()
    }

    pub(super) const fn audio_group_level(&self, group: fm_model::AudioGroupNumber) -> (i32, bool) {
        self.audio_group_levels[group.index()]
    }

    pub(super) fn set_input_audio_group(
        &mut self,
        input: InputId,
        group: Option<fm_model::AudioGroupNumber>,
    ) -> Result<(), NativeMasterError> {
        if !self.audio_strips.contains_key(&input) {
            return Err(NativeMasterError::MissingAudioRoute { input });
        }
        match group {
            Some(group) => self.audio_groups.insert(input, group),
            None => self.audio_groups.remove(&input),
        };
        Ok(())
    }

    pub(super) const fn set_audio_group_level(
        &mut self,
        group: fm_model::AudioGroupNumber,
        gain_millidb: i32,
        muted: bool,
    ) {
        self.audio_group_levels[group.index()] = (gain_millidb, muted);
    }

    pub(super) const fn set_aux_bus_level(
        &mut self,
        bus: fm_model::AuxBusNumber,
        gain_millidb: i32,
        muted: bool,
    ) {
        self.aux_bus_levels[bus.index()] = (gain_millidb, muted);
    }

    pub(super) fn set_aux_bus_dsp(
        &mut self,
        bus: fm_model::AuxBusNumber,
        dsp: fm_types::strip_dsp::StripDsp,
    ) {
        self.aux_bus_dsp[bus.index()] = (!dsp.is_default()).then_some(dsp);
    }

    pub(super) fn aux_bus_dsp(&self, bus: fm_model::AuxBusNumber) -> fm_types::strip_dsp::StripDsp {
        self.aux_bus_dsp[bus.index()].unwrap_or(fm_types::strip_dsp::StripDsp::DEFAULT)
    }

    pub(super) fn output_aux_bus(&self, output: OutputId) -> Option<fm_model::AuxBusNumber> {
        self.output_aux_buses.get(&output).copied()
    }

    pub(super) fn set_output_aux_bus(
        &mut self,
        output: OutputId,
        bus: Option<fm_model::AuxBusNumber>,
    ) {
        match bus {
            Some(bus) => self.output_aux_buses.insert(output, bus),
            None => self.output_aux_buses.remove(&output),
        };
    }

    pub(super) fn output_mix_minus(&self, output: OutputId) -> Option<InputId> {
        self.output_mix_minus.get(&output).copied()
    }

    pub(super) const fn output_mix_minus_map(&self) -> &BTreeMap<OutputId, InputId> {
        &self.output_mix_minus
    }

    pub(super) fn set_output_mix_minus(&mut self, output: OutputId, input: Option<InputId>) {
        match input {
            Some(input) => self.output_mix_minus.insert(output, input),
            None => self.output_mix_minus.remove(&output),
        };
    }

    pub(super) fn native_aux_states(&self) -> Result<Vec<(MixBus, GroupState)>, NativeMasterError> {
        fm_model::AuxBusNumber::ALL
            .into_iter()
            .map(|bus| {
                let (gain, muted) = self.aux_bus_levels[bus.index()];
                Ok((native_aux_bus(bus), native_group_state(gain, muted)?))
            })
            .collect()
    }

    pub(super) const fn set_audio_group_solo(
        &mut self,
        group: fm_model::AudioGroupNumber,
        soloed: bool,
    ) {
        self.audio_group_solos[group.index()] = soloed;
    }

    pub(super) const fn set_audio_group_parent(
        &mut self,
        group: fm_model::AudioGroupNumber,
        parent: Option<fm_model::AudioGroupNumber>,
    ) {
        self.audio_group_parents[group.index()] = parent;
    }

    pub(super) const fn set_audio_solo_mode(&mut self, mode: fm_model::AudioSoloMode) {
        self.audio_solo_mode = mode;
    }

    pub(super) const fn audio_solo_mode(&self) -> fm_model::AudioSoloMode {
        self.audio_solo_mode
    }

    pub(super) fn audio_dsp(&self, input: InputId) -> fm_types::strip_dsp::StripDsp {
        self.audio_dsp
            .get(&input)
            .copied()
            .unwrap_or(fm_types::strip_dsp::StripDsp::DEFAULT)
    }

    pub(super) const fn master_audio_dsp(&self) -> &fm_types::strip_dsp::StripDsp {
        &self.master_audio_dsp
    }

    pub(super) fn set_audio_dsp(
        &mut self,
        target: fm_types::strip_dsp::StripDspTarget,
        chain: fm_types::strip_dsp::StripDsp,
    ) -> Result<(), NativeMasterError> {
        match target {
            fm_types::strip_dsp::StripDspTarget::Master => self.master_audio_dsp = chain,
            fm_types::strip_dsp::StripDspTarget::Aux(bus) => {
                self.aux_bus_dsp[bus.index()] = (!chain.is_default()).then_some(chain);
            }
            fm_types::strip_dsp::StripDspTarget::Input(input) => {
                if !self.audio_strips.contains_key(&input) {
                    return Err(NativeMasterError::MissingAudioRoute { input });
                }
                if chain.is_default() {
                    self.audio_dsp.remove(&input);
                } else {
                    self.audio_dsp.insert(input, chain);
                }
            }
        }
        Ok(())
    }

    pub(super) fn apply_audio_dsp(
        &self,
        mixer: &mut MasterMixer,
        master: bool,
    ) -> Result<(), NativeMasterError> {
        for input in self.audio_strips.keys().copied() {
            if mixer.input_state(input).is_some() {
                mixer.set_input_dsp(input, &self.audio_dsp(input))?;
            }
        }
        if master {
            mixer.set_master_dsp(&self.master_audio_dsp)?;
        }
        Ok(())
    }

    pub(super) const fn audio_group_topology(
        &self,
        group: fm_model::AudioGroupNumber,
    ) -> (bool, Option<fm_model::AudioGroupNumber>) {
        (
            self.audio_group_solos[group.index()],
            self.audio_group_parents[group.index()],
        )
    }

    pub(super) fn apply_group_topology(
        &self,
        mixer: &mut MasterMixer,
    ) -> Result<(), NativeMasterError> {
        mixer.set_solo_mode(native_solo_mode(self.audio_solo_mode));
        for group in fm_model::AudioGroupNumber::ALL {
            mixer.set_group_parent(native_mixer_group(group), None)?;
        }
        for group in fm_model::AudioGroupNumber::ALL {
            let (soloed, parent) = self.audio_group_topology(group);
            mixer.set_group_soloed(native_mixer_group(group), soloed);
            mixer.set_group_parent(native_mixer_group(group), parent.map(native_mixer_group))?;
        }
        Ok(())
    }

    pub(super) fn native_group_states(
        &self,
    ) -> Result<Vec<(MixerGroup, GroupState)>, NativeMasterError> {
        fm_model::AudioGroupNumber::ALL
            .into_iter()
            .map(|group| {
                let (gain, muted) = self.audio_group_level(group);
                Ok((native_mixer_group(group), native_group_state(gain, muted)?))
            })
            .collect()
    }

    pub(super) fn set_input_audio_strip(
        &mut self,
        input: InputId,
        state: InputAudioStripState,
    ) -> Result<(), NativeMasterError> {
        let strip = self
            .audio_strips
            .get_mut(&input)
            .ok_or(NativeMasterError::MissingAudioRoute { input })?;
        *strip = state;
        Ok(())
    }
}

fn resolve_audio_route(
    input: InputId,
    inputs: &BTreeMap<InputId, &fm_model::Input>,
    resolved: &mut BTreeMap<InputId, NativeAudioRoute>,
    visiting: &mut BTreeSet<InputId>,
) -> Result<NativeAudioRoute, NativeProjectPlanError> {
    if let Some(route) = resolved.get(&input) {
        return Ok(*route);
    }
    if !visiting.insert(input) {
        return Err(NativeProjectPlanError::AudioCycle { input });
    }
    let model = inputs
        .get(&input)
        .ok_or(NativeProjectPlanError::MissingInput(input))?;
    let route = match model.kind {
        InputKind::Scene {
            audio_source: Some(source),
            ..
        } => resolve_audio_route(source, inputs, resolved, visiting)?,
        InputKind::Scene {
            audio_source: None, ..
        } => NativeAudioRoute::Silence,
        _ => NativeAudioRoute::Leaf(input),
    };
    visiting.remove(&input);
    resolved.insert(input, route);
    Ok(route)
}
