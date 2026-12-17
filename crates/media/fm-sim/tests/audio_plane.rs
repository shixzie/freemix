//! The simulated audio plane (AU-005): the persisted strip and Master chains
//! applied to deterministic simulated tones, with the same meters the native
//! daemon reports.

#![allow(clippy::float_cmp)]

use std::num::NonZeroU128;

use fm_frame::ClockDomainId;
use fm_sim::{
    SimulatedAudioConfig, SimulatedAudioPlane, SimulatedAudioStrip, SimulatedStripState,
    SimulatedTone,
};
use fm_switcher::ProgramFrame;
use fm_types::audio_bus::{AUX_BUS_COUNT, AudioSends, AuxBusNumber, BusSendState};
use fm_types::strip_dsp::{StripDsp, StripDspTarget};
use fm_types::{AudioFormat, ChannelLayout, FrameRate, InputId, SampleFormat, SampleRate};

const SAMPLE_RATE_HZ: u32 = 48_000;
const FRAME_RATE: u32 = 60;
const FRAME_SAMPLES: usize = 800;

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn format() -> AudioFormat {
    AudioFormat {
        sample_rate: SampleRate::new(SAMPLE_RATE_HZ).unwrap(),
        sample_format: SampleFormat::F32,
        channels: ChannelLayout::stereo(),
    }
}

fn frame_rate() -> FrameRate {
    FrameRate::new(FRAME_RATE, 1).unwrap()
}

fn clock() -> ClockDomainId {
    ClockDomainId::new(NonZeroU128::new(1).unwrap())
}

fn program(input: InputId) -> ProgramFrame {
    ProgramFrame {
        primary: input,
        secondary: None,
        transition_kind: None,
        mix_numerator: 0,
        mix_denominator: 1,
        mix_start_numerator: 0,
        mix_end_numerator: 0,
    }
}

fn config(input: InputId, dsp: StripDsp, tone: Option<SimulatedTone>) -> SimulatedAudioConfig {
    let mut config = SimulatedAudioConfig::new(format(), frame_rate());
    config.strips.push(SimulatedAudioStrip::new(
        input,
        SimulatedStripState::default(),
        dsp,
        tone,
    ));
    config
}

fn plane(config: SimulatedAudioConfig) -> SimulatedAudioPlane {
    SimulatedAudioPlane::new(config, clock()).unwrap()
}

/// Renders `frames` and appends every frame's Program PCM per channel.
fn accumulate(
    plane: &mut SimulatedAudioPlane,
    input: InputId,
    frames: std::ops::Range<u64>,
) -> Vec<Vec<f32>> {
    let mut pcm = vec![Vec::new(); plane.program_planes().len()];
    for frame in frames {
        plane.render(program(input), frame, &[]).unwrap();
        let samples = plane.program_samples();
        for (channel, rendered) in pcm.iter_mut().zip(plane.program_planes()) {
            channel.extend_from_slice(&rendered[..samples]);
        }
    }
    pcm
}

#[test]
fn polarity_invert_negates_every_rendered_sample() {
    let input = input(1);
    let tone = Some(SimulatedTone::new(997.0));
    let mut inverted_chain = StripDsp::DEFAULT;
    inverted_chain.invert_polarity = true;
    let mut normal = plane(config(input, StripDsp::DEFAULT, tone));
    let mut inverted = plane(config(input, inverted_chain, tone));
    let normal_pcm = accumulate(&mut normal, input, 0..60);
    let inverted_pcm = accumulate(&mut inverted, input, 0..60);

    for (normal_channel, inverted_channel) in normal_pcm.iter().zip(&inverted_pcm) {
        assert_eq!(normal_channel.len(), 48_000, "one second at 60 fps");
        assert_eq!(inverted_channel.len(), 48_000);
        for (normal, inverted) in normal_channel.iter().zip(inverted_channel) {
            assert_eq!(*inverted, -*normal);
        }
        // The last ten frames are bit-exact negations. (An exact zero sums to
        // +0.0 on both sides, so only nonzero samples carry the sign bit.)
        let last_ten_frames = normal_channel.len() - 10 * FRAME_SAMPLES;
        for (normal, inverted) in normal_channel[last_ten_frames..]
            .iter()
            .zip(&inverted_channel[last_ten_frames..])
        {
            if *normal == 0.0 {
                assert_eq!(*inverted, 0.0);
            } else {
                assert_eq!(inverted.to_bits(), (-*normal).to_bits());
            }
        }
    }
}

#[test]
fn bypassed_chain_renders_exactly_the_default_chain_pcm() {
    let input = input(2);
    let tone = Some(SimulatedTone::new(440.0));
    let mut bypassed_chain = StripDsp::DEFAULT;
    bypassed_chain.bypass = true;
    let mut default_plane = plane(config(input, StripDsp::DEFAULT, tone));
    let mut bypassed_plane = plane(config(input, bypassed_chain, tone));
    let default_pcm = accumulate(&mut default_plane, input, 0..30);
    let bypassed_pcm = accumulate(&mut bypassed_plane, input, 0..30);

    assert_eq!(default_pcm, bypassed_pcm);
}

#[test]
fn master_limiter_caps_the_true_peak_and_reports_gain_reduction() {
    let input = input(3);
    let mut config = config(input, StripDsp::DEFAULT, Some(SimulatedTone::new(997.0)));
    // -18 dBFS + 24 dB = +6 dBFS into the Master chain.
    config.strips[0].state.gain_millidb = 24_000;
    config.master_dsp.limiter.enabled = true;
    config.master_dsp.limiter.ceiling_millidb = -1_000;
    let mut plane = plane(config);
    let pcm = accumulate(&mut plane, input, 0..120);

    let peak = pcm.iter().fold(0.0_f32, |peak, channel| {
        channel
            .iter()
            .fold(peak, |peak, sample| peak.max(sample.abs()))
    });
    let ceiling = 10.0_f32.powf(-1.0 / 20.0);
    assert!(
        peak <= ceiling * 1.000_001,
        "peak {peak} exceeds the limiter ceiling {ceiling}"
    );
    assert!(peak > 0.8, "the hot tone should drive the limiter: {peak}");

    let meters = plane.take_meters();
    let (_, dynamics) = meters
        .dynamics
        .iter()
        .find(|(target, _)| target.is_none())
        .expect("the Master chain reports dynamics");
    let reduction = dynamics
        .limiter_db
        .expect("the limiter is running and reports gain reduction");
    assert!(reduction > 0.5, "limiter reduction {reduction} dB");
}

#[test]
fn loudness_reset_restarts_integrated_but_not_momentary() {
    let input = input(4);
    let mut plane = plane(config(
        input,
        StripDsp::DEFAULT,
        Some(SimulatedTone::new(997.0)),
    ));
    accumulate(&mut plane, input, 0..90);
    {
        let meters = plane.take_meters();
        let (_, master) = meters.loudness.first().expect("the Master meter");
        assert!(master.momentary_lufs.is_some(), "1.5 s fills 400 ms");
        assert!(master.integrated_lufs.is_some());
    }

    plane
        .render(program(input), 90, &[StripDspTarget::Master])
        .unwrap();
    let meters = plane.take_meters();
    let (_, master) = meters.loudness.first().expect("the Master meter");
    assert!(
        master.momentary_lufs.is_some(),
        "momentary keeps running across a reset"
    );
    assert_eq!(
        master.integrated_lufs, None,
        "integrated restarts from the reset"
    );
}

#[test]
fn the_plane_is_deterministic_for_a_frame() {
    let input = input(5);
    let tone = Some(SimulatedTone::new(997.0));
    let mut first = plane(config(input, StripDsp::DEFAULT, tone));
    let mut second = plane(config(input, StripDsp::DEFAULT, tone));
    let first_pcm = accumulate(&mut first, input, 0..12);
    let second_pcm = accumulate(&mut second, input, 0..12);
    assert_eq!(first_pcm, second_pcm);

    // The same frame rendered from two identical fresh planes is identical.
    let mut third = plane(config(input, StripDsp::DEFAULT, tone));
    let mut fourth = plane(config(input, StripDsp::DEFAULT, tone));
    let third_pcm = accumulate(&mut third, input, 7..8);
    let fourth_pcm = accumulate(&mut fourth, input, 7..8);
    assert_eq!(third.sample_span(), fourth.sample_span());
    assert_eq!(third_pcm, fourth_pcm);
}

#[test]
fn frozen_inputs_are_silent_until_unfrozen() {
    let input = input(1);
    let mut plane = plane(config(
        input,
        StripDsp::DEFAULT,
        Some(SimulatedTone::new(997.0)),
    ));

    plane.set_frozen_inputs([input]);
    let frozen = accumulate(&mut plane, input, 0..30);
    assert!(
        frozen.iter().flatten().all(|sample| *sample == 0.0),
        "a frozen input contributes no audio"
    );

    plane.set_frozen_inputs([]);
    let resumed = accumulate(&mut plane, input, 30..60);
    assert!(
        resumed.iter().flatten().any(|sample| *sample != 0.0),
        "unfreezing restores the input's tone"
    );
}

#[test]
fn aux_buses_render_sends_bus_faders_mutes_and_meters() {
    let id = input(1);
    let bus_a = AuxBusNumber::new(1).unwrap();
    let bus_b = AuxBusNumber::new(2).unwrap();
    let bus_c = AuxBusNumber::new(3).unwrap();
    let mut config = config(id, StripDsp::DEFAULT, Some(SimulatedTone::new(997.0)));
    config.strips[0].sends = AudioSends::MASTER
        .with_master(false)
        .with_aux_send(bus_a, BusSendState::UNITY)
        .with_aux_send(
            bus_b,
            BusSendState {
                enabled: true,
                level_millidb: -12_000,
                tap: fm_types::audio_bus::SendTap::PostFader,
            },
        )
        .with_aux_send(bus_c, BusSendState::UNITY);
    config.aux_buses[bus_a.index()].gain_millidb = -6_000;
    config.aux_buses[bus_c.index()].muted = true;
    let mut plane = plane(config);
    plane.render(program(id), 0, &[]).unwrap();
    assert!(
        plane
            .program_planes()
            .iter()
            .all(|channel| channel[..plane.program_samples()]
                .iter()
                .all(|sample| *sample == 0.0)),
        "Master send off leaves Program silent"
    );

    let channels = plane.program_planes().len();
    let samples = plane.program_samples();
    let bus_planes = |bus: AuxBusNumber| {
        let start = bus.index() * channels;
        &plane.aux_planes()[start..start + channels]
    };
    let a = bus_planes(bus_a);
    let b = bus_planes(bus_b);
    let c = bus_planes(bus_c);
    assert!(
        a.iter()
            .all(|channel| channel[..samples].iter().any(|s| s.abs() > 0.01))
    );
    assert!(
        c.iter()
            .all(|channel| channel[..samples].iter().all(|s| *s == 0.0))
    );
    let post = 10.0_f32.powf(-12.0 / 20.0);
    let a_gain = 10.0_f32.powf(-6.0 / 20.0);
    for ((a, b), c) in a.iter().zip(b).zip(c) {
        for sample in 0..samples {
            // A is the pre-fader send with its -6 dB bus fader; B is the
            // post-fader -12 dB send on a unity bus; C is muted.
            assert!((b[sample] - a[sample] * post / a_gain).abs() < 1.0e-5);
            assert_eq!(c[sample], 0.0);
        }
    }

    let meters = plane.take_meters();
    assert_eq!(meters.aux.len(), AUX_BUS_COUNT * channels);
    let peak = |bus: AuxBusNumber| {
        meters.aux[bus.index() * channels..(bus.index() + 1) * channels]
            .iter()
            .map(|meter| meter.peak)
            .fold(0.0_f32, f32::max)
    };
    assert!(peak(bus_a) > 0.05);
    assert!((peak(bus_b) - peak(bus_a) * post / a_gain).abs() < 1.0e-5);
    assert_eq!(peak(bus_c), 0.0);
    for bus in AuxBusNumber::ALL.into_iter().skip(3) {
        assert_eq!(peak(bus), 0.0);
    }
}

/// IN-023/SW-012: the simulated plane renders logical-output audio maps,
/// including a secondary-mix crossfade and silence.
#[test]
#[allow(clippy::too_many_lines)] // master, silence, and a crossfade in one render
fn output_audio_renders_mix_crossfades_master_and_silence() {
    use fm_sim::SimulatedOutputAudioPlan;
    use fm_switcher::{AudioSource, MixAudio, MixAudioSource, MixBankFrame};
    use fm_types::OutputId;

    let first = input(1);
    let second = input(2);
    let mut config = SimulatedAudioConfig::new(format(), frame_rate());
    config.strips.push(SimulatedAudioStrip::new(
        first,
        SimulatedStripState::default(),
        StripDsp::DEFAULT,
        Some(SimulatedTone::new(440.0)),
    ));
    config.strips.push(SimulatedAudioStrip::new(
        second,
        SimulatedStripState::default(),
        StripDsp::DEFAULT,
        Some(SimulatedTone::new(1_000.0)),
    ));
    let first_only = SimulatedOutputAudioPlan {
        output: OutputId::new(NonZeroU128::new(7).unwrap()),
        audio: AudioSource::Mix(MixAudio {
            primary: MixAudioSource::Input(first),
            secondary: None,
            numerator: 0,
            denominator: 1,
        }),
    };
    let second_only = SimulatedOutputAudioPlan {
        audio: AudioSource::Mix(MixAudio {
            primary: MixAudioSource::Input(second),
            secondary: None,
            numerator: 0,
            denominator: 1,
        }),
        ..first_only
    };
    let crossfade = SimulatedOutputAudioPlan {
        audio: AudioSource::Mix(MixAudio {
            primary: MixAudioSource::Input(first),
            secondary: Some(MixAudioSource::Input(second)),
            numerator: 3,
            denominator: 4,
        }),
        ..first_only
    };
    let master = SimulatedOutputAudioPlan {
        audio: AudioSource::Master,
        ..first_only
    };
    let silent = SimulatedOutputAudioPlan {
        output: OutputId::new(NonZeroU128::new(8).unwrap()),
        audio: AudioSource::Silent,
    };

    let mut a = plane(config.clone());
    a.render_with_outputs(
        program(first),
        0,
        &[],
        &[first_only],
        &MixBankFrame::empty(),
    )
    .unwrap();
    let mut b = plane(config.clone());
    b.render_with_outputs(
        program(first),
        0,
        &[],
        &[second_only],
        &MixBankFrame::empty(),
    )
    .unwrap();
    let mut mixed = plane(config.clone());
    mixed
        .render_with_outputs(program(first), 0, &[], &[crossfade], &MixBankFrame::empty())
        .unwrap();
    let mut master_plane = plane(config);
    master_plane
        .render_with_outputs(
            program(first),
            0,
            &[],
            &[master, silent],
            &MixBankFrame::empty(),
        )
        .unwrap();

    let samples = mixed.program_samples();
    let a_planes = a.output_planes(first_only.output).unwrap();
    let b_planes = b.output_planes(second_only.output).unwrap();
    let x_planes = mixed.output_planes(crossfade.output).unwrap();
    for channel in 0..a_planes.len() {
        for sample in 0..samples {
            let expected = 0.25 * a_planes[channel][sample] + 0.75 * b_planes[channel][sample];
            assert!(
                (x_planes[channel][sample] - expected).abs() < 1.0e-6,
                "crossfade sample {sample} on channel {channel}"
            );
        }
    }
    let master_planes = master_plane.output_planes(master.output).unwrap();
    for (mapped, rendered) in master_planes.iter().zip(master_plane.program_planes()) {
        assert_eq!(mapped[..samples], rendered[..samples]);
    }
    assert!(
        master_plane
            .output_planes(silent.output)
            .unwrap()
            .iter()
            .all(|plane| plane[..samples].iter().all(|sample| *sample == 0.0))
    );
}

/// IN-023/SW-012: logical-output audio maps resolve the legacy project audio
/// bus graph: root buses carry Program, sends sum upstream buses, and an
/// unknown bus gets silence.
#[test]
#[allow(clippy::too_many_lines)] // the bus graph and capture fallback in one scenario
fn output_audio_resolves_the_legacy_project_bus_graph() {
    use fm_sim::{SimulatedOutputAudioPlan, SimulatedProjectBus, SimulatedProjectOutput};
    use fm_switcher::{AudioSource, MixBankFrame};
    use fm_types::{BusId, OutputId};

    let source = input(1);
    let mut config = SimulatedAudioConfig::new(format(), frame_rate());
    config.strips.push(SimulatedAudioStrip::new(
        source,
        SimulatedStripState::default(),
        StripDsp::DEFAULT,
        Some(SimulatedTone::new(440.0)),
    ));
    let bus = |value: u128| BusId::new(NonZeroU128::new(value).unwrap());
    let output = |value: u128| OutputId::new(NonZeroU128::new(value).unwrap());
    let root = bus(10);
    let mid = bus(11);
    let leaf = bus(12);
    config.project_buses = vec![
        SimulatedProjectBus {
            id: root,
            sends: vec![mid, leaf],
        },
        SimulatedProjectBus {
            id: mid,
            sends: vec![leaf],
        },
        SimulatedProjectBus {
            id: leaf,
            sends: Vec::new(),
        },
    ];
    config.project_outputs = vec![
        SimulatedProjectOutput {
            output: output(30),
            audio_source: root,
        },
        SimulatedProjectOutput {
            output: output(31),
            audio_source: leaf,
        },
        SimulatedProjectOutput {
            output: output(32),
            audio_source: bus(99),
        },
    ];
    let mut plane = plane(config);
    let routes = [
        SimulatedOutputAudioPlan {
            output: output(7),
            audio: AudioSource::Bus(root),
        },
        SimulatedOutputAudioPlan {
            output: output(8),
            audio: AudioSource::Bus(mid),
        },
        SimulatedOutputAudioPlan {
            output: output(9),
            audio: AudioSource::Bus(leaf),
        },
        SimulatedOutputAudioPlan {
            output: output(10),
            audio: AudioSource::Bus(bus(99)),
        },
    ];
    plane
        .render_with_outputs(program(source), 0, &[], &routes, &MixBankFrame::empty())
        .unwrap();
    let samples = plane.program_samples();
    let program = plane.program_planes()[0][..samples].to_vec();
    for (expected, bus_output) in [
        (1.0_f32, output(7)),
        (1.0, output(8)),
        (2.0, output(9)),
        (0.0, output(10)),
    ] {
        let planes = plane.output_planes(bus_output).unwrap();
        for (rendered, program) in planes[0][..samples].iter().zip(&program) {
            assert!(
                (rendered - program * expected).abs() < 1.0e-6,
                "output {bus_output} expected gain {expected}"
            );
        }
    }
    assert_eq!(plane.rendered_project_outputs().len(), 3);
    for (expected, project_output) in [(1.0_f32, output(30)), (2.0, output(31)), (1.0, output(32))]
    {
        let planes = plane.project_output_planes(project_output).unwrap();
        for (rendered, program) in planes[0][..samples].iter().zip(&program) {
            assert!(
                (rendered - program * expected).abs() < 1.0e-6,
                "project output {project_output} expected gain {expected}"
            );
        }
    }
    // A capture follows the logical route first, then the project output's
    // legacy route, and the first realized project output when unselected.
    assert_eq!(
        plane.capture_planes(Some(output(8)), &[]),
        plane.output_planes(output(8)).unwrap()
    );
    for project_output in [output(30), output(31)] {
        assert_eq!(
            plane.capture_planes(Some(project_output), &[project_output]),
            plane.project_output_planes(project_output).unwrap()
        );
    }
    assert_eq!(
        plane.capture_planes(None, &[output(31), output(32)]),
        plane.project_output_planes(output(31)).unwrap()
    );
    assert_eq!(plane.capture_planes(None, &[]), plane.program_planes());
}
/// SW-012: Program/Main audio gains come from `MixBank`'s Main frame when
/// present, not the separately supplied `ProgramFrame`.
#[test]
fn main_program_audio_follows_the_mix_bank_main_frame() {
    use fm_switcher::{
        FadeToBlackFrame, MixAudio, MixAudioSource, MixBankFrame, MixFrame, MixId, MixLayer,
        OVERLAY_CHANNEL_COUNT,
    };

    let first = input(1);
    let second = input(2);
    let mut config = SimulatedAudioConfig::new(format(), frame_rate());
    config.strips.push(SimulatedAudioStrip::new(
        first,
        SimulatedStripState::default(),
        StripDsp::DEFAULT,
        Some(SimulatedTone::new(440.0)),
    ));
    config.strips.push(SimulatedAudioStrip::new(
        second,
        SimulatedStripState::default(),
        StripDsp::DEFAULT,
        Some(SimulatedTone::new(1_000.0)),
    ));
    let main = MixFrame {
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
    };
    let mixes = MixBankFrame {
        frame: 0,
        mixes: vec![main],
    };
    let mut expected = plane(config.clone());
    expected
        .render_with_outputs(program(second), 0, &[], &[], &MixBankFrame::empty())
        .unwrap();
    let mut from_bank = plane(config);
    from_bank
        .render_with_outputs(program(first), 0, &[], &[], &mixes)
        .unwrap();
    let samples = from_bank.program_samples();
    assert_eq!(
        &from_bank.program_planes()[0][..samples],
        &expected.program_planes()[0][..samples]
    );
}

/// SW-004/SW-012/IN-023: the simulated plane fades Master and every output
/// route over its own trajectory, keeps excluded outputs live, and resolves
/// capture audio with the native fallback precedence.
#[test]
#[allow(clippy::too_many_lines, clippy::cast_possible_truncation)] // fade, exclusion, settle, and capture in one scenario
fn fade_to_black_fades_output_audio_and_keeps_excluded_capture_live() {
    use fm_sim::{SimulatedFadeToBlack, SimulatedOutputAudioPlan};
    use fm_switcher::{AudioSource, MixBankFrame, SwitcherCommand, SwitcherState};
    use fm_types::OutputId;

    let source = input(1);
    let preview = input(2);
    let output = |value: u128| OutputId::new(NonZeroU128::new(value).unwrap());
    let routed = output(7);
    let excluded = output(8);
    let silent = output(9);
    let mut config = SimulatedAudioConfig::new(format(), frame_rate());
    config.strips.push(SimulatedAudioStrip::new(
        source,
        SimulatedStripState::default(),
        StripDsp::DEFAULT,
        Some(SimulatedTone::new(440.0)),
    ));
    config.strips.push(SimulatedAudioStrip::new(
        preview,
        SimulatedStripState::default(),
        StripDsp::DEFAULT,
        None,
    ));
    let plans = [
        SimulatedOutputAudioPlan {
            output: routed,
            audio: AudioSource::Input(source),
        },
        SimulatedOutputAudioPlan {
            output: excluded,
            audio: AudioSource::Master,
        },
        SimulatedOutputAudioPlan {
            output: silent,
            audio: AudioSource::Silent,
        },
    ];

    let mut switcher = SwitcherState::new(vec![source, preview], source, preview).unwrap();
    switcher
        .apply(SwitcherCommand::SetFadeToBlackOutput {
            output: excluded,
            affected: false,
        })
        .unwrap();
    switcher.request_fade_to_black(true, 1).unwrap();
    let fade = SimulatedFadeToBlack::from_switcher(&switcher);
    assert!(!fade.excludes(routed));
    assert!(fade.excludes(excluded));

    // The reference stays live; the faded frame shares its generator phase
    // because both planes are built from the same configuration.
    let mut reference = plane(config.clone());
    reference
        .render_with_outputs(program(source), 0, &[], &plans, &MixBankFrame::empty())
        .unwrap();
    let mut faded = plane(config);
    faded
        .render_with_fade(
            program(source),
            0,
            &[],
            &plans,
            &MixBankFrame::empty(),
            &fade,
        )
        .unwrap();
    let samples = faded.program_samples();

    // Shared fade ramps live-to-black across the frame; Master and the routed
    // output both hear it, ending in silence.
    let live_master = &reference.program_planes()[0][..samples];
    let master = &faded.program_planes()[0][..samples];
    let live_route = &reference.output_planes(routed).unwrap()[0][..samples];
    let route = &faded.output_planes(routed).unwrap()[0][..samples];
    assert!(live_route.iter().any(|sample| sample.abs() > 1.0e-4));
    let first_audible = live_master
        .iter()
        .position(|sample| sample.abs() > 1.0e-4)
        .unwrap();
    assert!(master[first_audible].abs() < live_master[first_audible].abs());
    assert_eq!(master[samples - 1], 0.0);
    assert_eq!(route[samples - 1], 0.0);
    // Both share the same linear live-to-black gain across the frame.
    for (index, ((faded, live), (routed_sample, routed_live))) in master
        .iter()
        .zip(live_master)
        .zip(route.iter().zip(live_route))
        .enumerate()
    {
        let step = f64::from(u32::try_from(index + 1).unwrap());
        let total = f64::from(u32::try_from(samples).unwrap());
        let gain = 1.0 - step / total;
        let expected = (f64::from(*live) * gain) as f32;
        assert!(
            (*faded - expected).abs() < 1.0e-5,
            "Master sample {index}: {faded} vs {expected}"
        );
        let expected_routed = (f64::from(*routed_live) * gain) as f32;
        assert!(
            (*routed_sample - expected_routed).abs() < 1.0e-5,
            "routed sample {index}: {routed_sample} vs {expected_routed}"
        );
    }

    // The excluded output's Master map and a capture of it stay unfaded.
    let reference_excluded = reference.output_planes(excluded).unwrap();
    let excluded_planes = faded.output_planes(excluded).unwrap();
    assert_eq!(
        &excluded_planes[0][..samples],
        &reference_excluded[0][..samples]
    );
    assert_eq!(
        &faded.capture_planes(Some(excluded), &[])[0][..samples],
        &reference.program_planes()[0][..samples]
    );
    assert_eq!(
        faded.capture_planes(Some(routed), &[]),
        faded.output_planes(routed).unwrap()
    );
    assert_eq!(
        &faded.capture_planes(Some(output(99)), &[])[0][..samples],
        master
    );
    // An unselected capture follows the first realized project output.
    assert_eq!(
        &faded.capture_planes(None, &[excluded])[0][..samples],
        &reference.program_planes()[0][..samples]
    );

    // Once the controller settles black, only the excluded output stays
    // audible; a silent map remains silence.
    let _ = switcher.advance_frame_events();
    let settled = SimulatedFadeToBlack::from_switcher(&switcher);
    assert_eq!(
        settled.shared().target(),
        fm_switcher::FadeToBlackTarget::Black
    );
    faded
        .render_with_fade(
            program(source),
            1,
            &[],
            &plans,
            &MixBankFrame::empty(),
            &settled,
        )
        .unwrap();
    let samples = faded.program_samples();
    assert!(
        faded.program_planes()[0][..samples]
            .iter()
            .all(|sample| *sample == 0.0)
    );
    assert!(
        faded.output_planes(routed).unwrap()[0][..samples]
            .iter()
            .all(|sample| *sample == 0.0)
    );
    assert!(
        faded.output_planes(excluded).unwrap()[0][..samples]
            .iter()
            .any(|sample| sample.abs() > 1.0e-4)
    );
    assert!(
        faded.output_planes(silent).unwrap()[0][..samples]
            .iter()
            .all(|sample| *sample == 0.0)
    );
}
