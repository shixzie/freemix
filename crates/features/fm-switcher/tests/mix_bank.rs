use std::num::NonZeroU128;

use fm_switcher::{
    FadeToBlackCurve, FadeToBlackTarget, MAX_MIX_BANK_INPUTS, MAX_MIX_TRANSITION_DURATION_FRAMES,
    MAX_OVERLAY_QUEUE_DEPTH, MAX_PENDING_MIX_EFFECTS, MAX_SECONDARY_MIXES, MIX_BANK_CAPACITY,
    MissingMediaFallback, MixAudioSource, MixBank, MixBankCommand, MixBankError, MixBankEvent,
    MixConfig, MixEffect, MixId, MixLayer, MixMode, MixOverlay, MixSet, MixSource,
    MixStingerAction, OverlayBorderPreset, OverlayChannelId, OverlayMotion, OverlayPositionPreset,
    OverlayTransitionKind, StingerSlotId, TBarPosition, TransitionKind,
};
use fm_types::InputId;

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn mix(number: u8) -> MixId {
    MixId::new(number).unwrap()
}

fn src(value: u128) -> MixSource {
    MixSource::Input(input(value))
}

fn bank() -> MixBank {
    MixBank::new((1..=6).map(input).collect(), input(1), input(2)).unwrap()
}

fn add_pp(bank: &mut MixBank, number: u8, program: MixSource, preview: MixSource) {
    bank.apply(MixBankCommand::AddMix {
        mix: mix(number),
        config: MixConfig::PreviewProgram { program, preview },
    })
    .unwrap();
}

fn add_output_only(bank: &mut MixBank, number: u8, program: MixSource) {
    bank.apply(MixBankCommand::AddMix {
        mix: mix(number),
        config: MixConfig::OutputOnly { program },
    })
    .unwrap();
}

#[test]
fn bank_addresses_main_plus_fifteen_secondary_mixes() {
    assert_eq!(MAX_SECONDARY_MIXES, 15);
    assert_eq!(MIX_BANK_CAPACITY, 16);
    assert_eq!(MixId::new(0), None);
    assert_eq!(MixId::new(17), None);
    assert!(MixId::MAIN.is_main());

    let mut bank = bank();
    for number in 2..=16 {
        add_pp(&mut bank, number, src(3), src(4));
    }
    assert_eq!(bank.configured_mixes().len(), 16);
    let (frame, _) = bank.advance_frame();
    assert_eq!(frame.mixes.len(), 16);
    assert_eq!(
        frame
            .mixes
            .iter()
            .map(|m| m.mix.number())
            .collect::<Vec<_>>(),
        (1..=16).collect::<Vec<_>>()
    );

    assert_eq!(
        bank.apply(MixBankCommand::AddMix {
            mix: mix(5),
            config: MixConfig::OutputOnly { program: src(1) },
        }),
        Err(MixBankError::MixAlreadyExists(mix(5)))
    );
}

#[test]
fn construction_validates_inputs_and_main_sources() {
    assert_eq!(
        MixBank::new(vec![input(1), input(2), input(1)], input(1), input(2)),
        Err(MixBankError::DuplicateInput(input(1)))
    );
    let too_many = (1..=u128::try_from(MAX_MIX_BANK_INPUTS).unwrap() + 1)
        .map(input)
        .collect();
    assert_eq!(
        MixBank::new(too_many, input(1), input(2)),
        Err(MixBankError::TooManyInputs {
            requested: MAX_MIX_BANK_INPUTS + 1,
            maximum: MAX_MIX_BANK_INPUTS,
        })
    );
    assert_eq!(
        MixBank::new(vec![input(1), input(2)], input(1), input(9)),
        Err(MixBankError::UnknownInput(input(9)))
    );
    assert_eq!(
        MixBank::new(vec![input(1), input(2)], input(1), input(1)),
        Err(MixBankError::PreviewEqualsProgram {
            mix: MixId::MAIN,
            source: src(1),
        })
    );
}

#[test]
fn each_mix_cuts_and_transitions_independently() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));

    assert_eq!(
        bank.apply(MixBankCommand::Cut(mix(2))),
        Ok(vec![MixBankEvent::ProgramChanged {
            mix: mix(2),
            previous: src(3),
            program: src(4),
        }])
    );
    let main = bank.mix(MixId::MAIN).unwrap();
    assert_eq!((main.program(), main.preview()), (src(1), Some(src(2))));
    let second = bank.mix(mix(2)).unwrap();
    assert_eq!((second.program(), second.preview()), (src(4), Some(src(3))));

    bank.apply(MixBankCommand::Transition {
        mix: mix(2),
        kind: TransitionKind::Fade,
        duration_frames: 2,
    })
    .unwrap();
    assert_eq!(
        bank.apply(MixBankCommand::Cut(mix(2))),
        Err(MixBankError::TransitionInProgress(mix(2)))
    );
    // Main is unaffected by Mix 2's running transition.
    bank.apply(MixBankCommand::Cut(MixId::MAIN)).unwrap();

    let (frame0, events0) = bank.advance_frame();
    let m2 = frame0.mix(mix(2)).unwrap();
    assert_eq!(m2.primary, MixLayer::Input(input(4)));
    assert_eq!(m2.secondary, Some(MixLayer::Input(input(3))));
    assert_eq!((m2.mix_numerator, m2.mix_denominator), (0, 2));
    assert_eq!(events0, Vec::new());

    let (frame1, events1) = bank.advance_frame();
    assert_eq!(frame1.mix(mix(2)).unwrap().mix_numerator, 1);
    assert_eq!(
        events1,
        vec![
            MixBankEvent::ProgramChanged {
                mix: mix(2),
                previous: src(4),
                program: src(3),
            },
            MixBankEvent::TransitionCompleted {
                mix: mix(2),
                kind: TransitionKind::Fade,
                program: src(3),
            },
        ]
    );
    let (frame2, _) = bank.advance_frame();
    let m2 = frame2.mix(mix(2)).unwrap();
    assert_eq!(
        (m2.primary, m2.secondary),
        (MixLayer::Input(input(3)), None)
    );
    assert_eq!(m2.preview, Some(MixLayer::Input(input(4))));
}

#[test]
fn transition_durations_are_bounded() {
    let mut bank = bank();
    for duration_frames in [0, MAX_MIX_TRANSITION_DURATION_FRAMES + 1] {
        assert_eq!(
            bank.apply(MixBankCommand::Transition {
                mix: MixId::MAIN,
                kind: TransitionKind::Fade,
                duration_frames,
            }),
            Err(MixBankError::InvalidTransitionDuration {
                duration_frames,
                maximum: MAX_MIX_TRANSITION_DURATION_FRAMES,
            })
        );
    }
    assert!(bank.mix(MixId::MAIN).unwrap().transition().is_none());
}

#[test]
fn output_only_mix_has_no_preview_and_takes_directly() {
    let mut bank = bank();
    add_output_only(&mut bank, 3, src(5));
    assert_eq!(bank.mix(mix(3)).unwrap().mode(), MixMode::OutputOnly);

    assert_eq!(
        bank.apply(MixBankCommand::Cut(mix(3))),
        Err(MixBankError::PreviewUnavailable(mix(3)))
    );
    assert_eq!(
        bank.apply(MixBankCommand::SelectPreview {
            mix: mix(3),
            source: src(1),
        }),
        Err(MixBankError::PreviewUnavailable(mix(3)))
    );
    assert_eq!(
        bank.apply(MixBankCommand::CutTo {
            mix: MixId::MAIN,
            source: src(3),
        }),
        Err(MixBankError::DirectTakeRequiresOutputOnly(MixId::MAIN))
    );
    assert_eq!(
        bank.apply(MixBankCommand::CutTo {
            mix: mix(3),
            source: src(5),
        }),
        Err(MixBankError::SourceAlreadyProgram {
            mix: mix(3),
            source: src(5),
        })
    );

    bank.apply(MixBankCommand::CutTo {
        mix: mix(3),
        source: src(6),
    })
    .unwrap();
    bank.apply(MixBankCommand::TransitionTo {
        mix: mix(3),
        source: src(4),
        kind: TransitionKind::Wipe,
        duration_frames: 1,
    })
    .unwrap();
    let (frame, events) = bank.advance_frame();
    let m3 = frame.mix(mix(3)).unwrap();
    assert_eq!(m3.preview, None);
    assert_eq!(m3.primary, MixLayer::Input(input(6)));
    assert_eq!(m3.secondary, Some(MixLayer::Input(input(4))));
    assert_eq!(m3.transition_kind, Some(TransitionKind::Wipe));
    assert!(events.contains(&MixBankEvent::TransitionCompleted {
        mix: mix(3),
        kind: TransitionKind::Wipe,
        program: src(4),
    }));
    let state = bank.mix(mix(3)).unwrap();
    assert_eq!((state.program(), state.preview()), (src(4), None));
}

#[test]
fn mode_switching_validates_and_main_keeps_preview() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    assert_eq!(
        bank.apply(MixBankCommand::SetOutputOnly(MixId::MAIN)),
        Err(MixBankError::MainMixRequiresPreview)
    );
    assert_eq!(
        bank.apply(MixBankCommand::AddMix {
            mix: MixId::MAIN,
            config: MixConfig::OutputOnly { program: src(1) },
        }),
        Err(MixBankError::MixAlreadyExists(MixId::MAIN))
    );
    assert_eq!(
        bank.apply(MixBankCommand::SetOutputOnly(mix(2))),
        Ok(vec![MixBankEvent::ModeChanged {
            mix: mix(2),
            mode: MixMode::OutputOnly,
        }])
    );
    assert_eq!(
        bank.apply(MixBankCommand::SetOutputOnly(mix(2))),
        Ok(vec![])
    );
    assert_eq!(
        bank.apply(MixBankCommand::EnablePreview {
            mix: mix(2),
            preview: src(3),
        }),
        Err(MixBankError::PreviewEqualsProgram {
            mix: mix(2),
            source: src(3),
        })
    );
    bank.apply(MixBankCommand::EnablePreview {
        mix: mix(2),
        preview: src(6),
    })
    .unwrap();
    assert_eq!(bank.mix(mix(2)).unwrap().preview(), Some(src(6)));
    assert_eq!(
        bank.apply(MixBankCommand::EnablePreview {
            mix: mix(2),
            preview: src(5),
        }),
        Err(MixBankError::PreviewAlreadyEnabled(mix(2)))
    );
}

#[test]
fn routing_rejects_self_routes_cycles_and_unknown_mixes() {
    let mut bank = bank();
    assert_eq!(
        bank.apply(MixBankCommand::AddMix {
            mix: mix(2),
            config: MixConfig::OutputOnly {
                program: MixSource::Mix(mix(2)),
            },
        }),
        Err(MixBankError::SelfRoute(mix(2)))
    );
    assert_eq!(
        bank.apply(MixBankCommand::AddMix {
            mix: mix(2),
            config: MixConfig::OutputOnly {
                program: MixSource::Mix(mix(9)),
            },
        }),
        Err(MixBankError::UnknownMix(mix(9)))
    );

    // Mix 3 <- Mix 2 <- Main.
    add_output_only(&mut bank, 2, MixSource::Mix(MixId::MAIN));
    add_output_only(&mut bank, 3, MixSource::Mix(mix(2)));

    let before = bank.clone();
    assert_eq!(
        bank.apply(MixBankCommand::SelectPreview {
            mix: MixId::MAIN,
            source: MixSource::Mix(mix(3)),
        }),
        Err(MixBankError::RoutingCycle {
            mix: MixId::MAIN,
            source: mix(3),
        })
    );
    assert_eq!(
        bank.apply(MixBankCommand::CutTo {
            mix: mix(2),
            source: MixSource::Mix(mix(3)),
        }),
        Err(MixBankError::RoutingCycle {
            mix: mix(2),
            source: mix(3),
        })
    );
    assert_eq!(
        bank.apply(MixBankCommand::TransitionTo {
            mix: mix(2),
            source: MixSource::Mix(mix(3)),
            kind: TransitionKind::Fade,
            duration_frames: 4,
        }),
        Err(MixBankError::RoutingCycle {
            mix: mix(2),
            source: mix(3),
        })
    );
    assert_eq!(bank, before, "rejected routes leave the bank unchanged");

    assert_eq!(
        bank.apply(MixBankCommand::RemoveMix(mix(2))),
        Err(MixBankError::MixReferenced {
            mix: mix(2),
            by: mix(3),
        })
    );
    assert_eq!(
        bank.apply(MixBankCommand::RemoveMix(MixId::MAIN)),
        Err(MixBankError::MainMixIsPermanent)
    );
    bank.apply(MixBankCommand::RemoveMix(mix(3))).unwrap();
    bank.apply(MixBankCommand::RemoveMix(mix(2))).unwrap();
    assert_eq!(bank.configured_mixes(), MixSet::single(MixId::MAIN));
}

#[test]
fn running_transition_endpoint_counts_as_a_route() {
    let mut bank = bank();
    add_output_only(&mut bank, 2, src(3));
    bank.apply(MixBankCommand::TransitionTo {
        mix: mix(2),
        source: MixSource::Mix(MixId::MAIN),
        kind: TransitionKind::Fade,
        duration_frames: 10,
    })
    .unwrap();
    assert_eq!(
        bank.apply(MixBankCommand::SelectPreview {
            mix: MixId::MAIN,
            source: MixSource::Mix(mix(2)),
        }),
        Err(MixBankError::RoutingCycle {
            mix: MixId::MAIN,
            source: mix(2),
        })
    );
}

#[test]
fn downstream_reads_are_delayed_exactly_one_frame() {
    let mut bank = bank();
    // Chain: Main -> Mix 2 -> Mix 3, plus Mix 4 reading Main with a higher
    // number and Main previewing Mix 5 with a lower number than its reader.
    add_output_only(&mut bank, 5, src(6));
    add_output_only(&mut bank, 2, MixSource::Mix(MixId::MAIN));
    add_output_only(&mut bank, 3, MixSource::Mix(mix(2)));
    bank.apply(MixBankCommand::SelectPreview {
        mix: MixId::MAIN,
        source: MixSource::Mix(mix(5)),
    })
    .unwrap();

    let (frame0, _) = bank.advance_frame();
    assert_eq!(frame0.frame, 0);
    assert_eq!(frame0.mix(mix(2)).unwrap().primary, MixLayer::Black);
    assert_eq!(frame0.mix(mix(3)).unwrap().primary, MixLayer::Black);
    assert_eq!(
        frame0.mix(MixId::MAIN).unwrap().preview,
        Some(MixLayer::Black)
    );

    let mut history = vec![frame0];
    for expected in 1..=4_u64 {
        let (frame, _) = bank.advance_frame();
        assert_eq!(frame.frame, expected);
        assert_eq!(
            frame.mix(mix(2)).unwrap().primary,
            MixLayer::Mix {
                mix: MixId::MAIN,
                frame: expected - 1,
            }
        );
        assert_eq!(
            frame.mix(mix(3)).unwrap().primary,
            MixLayer::Mix {
                mix: mix(2),
                frame: expected - 1,
            }
        );
        // Order-independent: Main (mix 1) reads Mix 5 from the previous frame too.
        assert_eq!(
            frame.mix(MixId::MAIN).unwrap().preview,
            Some(MixLayer::Mix {
                mix: mix(5),
                frame: expected - 1,
            })
        );
        history.push(frame);
    }

    // Chain latency: Mix 3 at frame 4 sees Mix 2's frame 3, which itself
    // shows Main's frame 2.
    let MixLayer::Mix {
        mix: upstream,
        frame: upstream_frame,
    } = history[4].mix(mix(3)).unwrap().primary
    else {
        panic!("mix 3 reads a mix");
    };
    assert_eq!((upstream, upstream_frame), (mix(2), 3));
    let upstream_frame = usize::try_from(upstream_frame).unwrap();
    assert_eq!(
        history[upstream_frame].mix(mix(2)).unwrap().primary,
        MixLayer::Mix {
            mix: MixId::MAIN,
            frame: 2,
        }
    );
    assert_eq!(
        history[2].mix(MixId::MAIN).unwrap().primary,
        MixLayer::Input(input(1))
    );
}

#[test]
fn transitions_between_mix_sources_resolve_both_layers_to_previous_frame() {
    let mut bank = bank();
    add_output_only(&mut bank, 2, src(3));
    add_pp(
        &mut bank,
        4,
        MixSource::Mix(MixId::MAIN),
        MixSource::Mix(mix(2)),
    );
    bank.advance_frame();
    bank.apply(MixBankCommand::Transition {
        mix: mix(4),
        kind: TransitionKind::Fade,
        duration_frames: 3,
    })
    .unwrap();
    let (frame, _) = bank.advance_frame();
    let m4 = frame.mix(mix(4)).unwrap();
    assert_eq!(
        m4.primary,
        MixLayer::Mix {
            mix: MixId::MAIN,
            frame: 0,
        }
    );
    assert_eq!(
        m4.secondary,
        Some(MixLayer::Mix {
            mix: mix(2),
            frame: 0,
        })
    );
}

#[test]
fn overlay_effect_applies_to_all_targets_at_the_next_boundary() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    add_output_only(&mut bank, 7, src(5));
    let channel = OverlayChannelId::new(2).unwrap();
    let targets = MixSet::from_mixes([mix(2), mix(7), mix(7)]);
    assert_eq!(targets.len(), 2);

    let (_, _) = bank.advance_frame();
    assert_eq!(
        bank.schedule_effect(
            MixEffect::OverlayOn {
                channel,
                source: src(6),
                duration_frames: 0,
            },
            targets,
        ),
        Ok(MixBankEvent::EffectScheduled {
            effect: MixEffect::OverlayOn {
                channel,
                source: src(6),
                duration_frames: 0,
            },
            targets,
            apply_frame: 1,
        })
    );
    // Not visible until the boundary.
    assert_eq!(bank.mix(mix(2)).unwrap().overlay(channel), None);
    assert_eq!(bank.pending_effects(), 1);

    let (frame1, events) = bank.advance_frame();
    assert_eq!(frame1.frame, 1);
    for target in [mix(2), mix(7)] {
        assert_eq!(
            frame1.mix(target).unwrap().overlays[channel.index()],
            Some(MixOverlay {
                source: MixLayer::Input(input(6)),
                opacity: u8::MAX,
            })
        );
    }
    assert_eq!(frame1.mix(MixId::MAIN).unwrap().overlays, [None; 8]);
    assert_eq!(
        events.last(),
        Some(&MixBankEvent::EffectApplied {
            effect: MixEffect::OverlayOn {
                channel,
                source: src(6),
                duration_frames: 0,
            },
            targets,
            frame: 1,
        })
    );
    assert_eq!(bank.pending_effects(), 0);

    bank.schedule_effect(
        MixEffect::OverlayOff {
            channel,
            duration_frames: 0,
        },
        MixSet::single(mix(7)),
    )
    .unwrap();
    let (frame2, _) = bank.advance_frame();
    assert_eq!(
        frame2.mix(mix(2)).unwrap().overlays[channel.index()],
        Some(MixOverlay {
            source: MixLayer::Input(input(6)),
            opacity: u8::MAX,
        })
    );
    assert_eq!(frame2.mix(mix(7)).unwrap().overlays[channel.index()], None);
}

#[test]
fn effect_scheduling_validates_targets_and_bounds() {
    let mut bank = bank();
    let channel = OverlayChannelId::new(1).unwrap();
    assert_eq!(
        bank.schedule_effect(
            MixEffect::OverlayOff {
                channel,
                duration_frames: 0,
            },
            MixSet::EMPTY
        ),
        Err(MixBankError::EmptyTargetSet)
    );
    assert_eq!(
        bank.schedule_effect(
            MixEffect::OverlayOff {
                channel,
                duration_frames: 0,
            },
            MixSet::from_mixes([MixId::MAIN, mix(9)]),
        ),
        Err(MixBankError::UnknownMix(mix(9)))
    );
    assert_eq!(
        bank.schedule_effect(
            MixEffect::OverlayOn {
                channel,
                source: src(42),
                duration_frames: 0,
            },
            MixSet::single(MixId::MAIN),
        ),
        Err(MixBankError::UnknownInput(input(42)))
    );
    for _ in 0..MAX_PENDING_MIX_EFFECTS {
        bank.schedule_effect(
            MixEffect::OverlayOff {
                channel,
                duration_frames: 0,
            },
            MixSet::single(MixId::MAIN),
        )
        .unwrap();
    }
    assert_eq!(
        bank.schedule_effect(
            MixEffect::OverlayOff {
                channel,
                duration_frames: 0,
            },
            MixSet::single(MixId::MAIN)
        ),
        Err(MixBankError::PendingEffectsFull {
            maximum: MAX_PENDING_MIX_EFFECTS,
        })
    );
    assert_eq!(bank.pending_effects(), MAX_PENDING_MIX_EFFECTS);
}

#[test]
fn stinger_effect_starts_synchronized_transitions_in_every_target() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    add_pp(&mut bank, 3, src(5), src(6));
    let slot = StingerSlotId::new(3).unwrap();
    let targets = MixSet::from_mixes([MixId::MAIN, mix(3)]);
    let effect = MixEffect::Stinger {
        slot,
        duration_frames: 2,
        action: MixStingerAction::Play {
            cut_point_frames: 1,
        },
    };
    bank.schedule_effect(effect, targets).unwrap();

    let (frame0, events0) = bank.advance_frame();
    for target in [MixId::MAIN, mix(3)] {
        let composed = frame0.mix(target).unwrap();
        assert_eq!(
            composed.transition_kind,
            Some(TransitionKind::Stinger(slot))
        );
        assert_eq!((composed.mix_numerator, composed.mix_denominator), (0, 2));
    }
    assert_eq!(frame0.mix(mix(2)).unwrap().transition_kind, None);
    assert_eq!(
        events0.last(),
        Some(&MixBankEvent::EffectApplied {
            effect,
            targets,
            frame: 0,
        })
    );

    let (_, events1) = bank.advance_frame();
    let completed: Vec<_> = events1
        .iter()
        .filter_map(|event| match event {
            MixBankEvent::TransitionCompleted { mix, program, .. } => Some((*mix, *program)),
            _ => None,
        })
        .collect();
    assert_eq!(completed, vec![(MixId::MAIN, src(2)), (mix(3), src(6))]);
}

#[test]
fn stinger_effect_is_all_or_nothing_at_the_boundary() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    add_output_only(&mut bank, 3, src(5));
    let slot = StingerSlotId::new(1).unwrap();
    let effect = MixEffect::Stinger {
        slot,
        duration_frames: 5,
        action: MixStingerAction::Play {
            cut_point_frames: 1,
        },
    };

    // Output-only targets cannot run a Preview-to-Program stinger.
    assert_eq!(
        bank.schedule_effect(effect, MixSet::from_mixes([mix(2), mix(3)])),
        Err(MixBankError::PreviewUnavailable(mix(3)))
    );

    // Valid when scheduled, invalidated before the boundary by a transition on Mix 2.
    let targets = MixSet::from_mixes([MixId::MAIN, mix(2)]);
    bank.schedule_effect(effect, targets).unwrap();
    bank.apply(MixBankCommand::Transition {
        mix: mix(2),
        kind: TransitionKind::Fade,
        duration_frames: 10,
    })
    .unwrap();
    let (frame, events) = bank.advance_frame();
    assert_eq!(
        events,
        vec![MixBankEvent::EffectRejected {
            effect,
            targets,
            frame: 0,
            error: MixBankError::TransitionInProgress(mix(2)),
        }]
    );
    // Main was a valid target but stays untouched.
    assert!(bank.mix(MixId::MAIN).unwrap().transition().is_none());
    assert_eq!(frame.mix(MixId::MAIN).unwrap().transition_kind, None);
}

#[test]
fn removed_target_rejects_pending_effect() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    let channel = OverlayChannelId::new(1).unwrap();
    let effect = MixEffect::OverlayOn {
        channel,
        source: src(5),
        duration_frames: 0,
    };
    let targets = MixSet::from_mixes([MixId::MAIN, mix(2)]);
    bank.schedule_effect(effect, targets).unwrap();
    bank.apply(MixBankCommand::RemoveMix(mix(2))).unwrap();
    let (_, events) = bank.advance_frame();
    assert_eq!(
        events,
        vec![MixBankEvent::EffectRejected {
            effect,
            targets,
            frame: 0,
            error: MixBankError::UnknownMix(mix(2)),
        }]
    );
    assert_eq!(bank.mix(MixId::MAIN).unwrap().overlay(channel), None);
}

#[test]
fn identical_command_sequences_produce_identical_frames() {
    fn run() -> Vec<(fm_switcher::MixBankFrame, Vec<MixBankEvent>)> {
        let mut bank = bank();
        add_output_only(&mut bank, 2, MixSource::Mix(MixId::MAIN));
        add_pp(&mut bank, 3, MixSource::Mix(mix(2)), src(4));
        bank.apply(MixBankCommand::Transition {
            mix: mix(3),
            kind: TransitionKind::Slide,
            duration_frames: 3,
        })
        .unwrap();
        bank.schedule_effect(
            MixEffect::OverlayOn {
                channel: OverlayChannelId::new(4).unwrap(),
                source: src(6),
                duration_frames: 0,
            },
            MixSet::from_mixes([mix(2), mix(3)]),
        )
        .unwrap();
        (0..6).map(|_| bank.advance_frame()).collect()
    }
    assert_eq!(run(), run());
}

#[test]
fn stinger_effect_applies_cut_fallback_to_every_target() {
    let mut bank = bank();
    add_pp(&mut bank, 3, src(5), src(6));
    let slot = StingerSlotId::new(2).unwrap();
    let targets = MixSet::from_mixes([MixId::MAIN, mix(3)]);
    let effect = MixEffect::Stinger {
        slot,
        duration_frames: 4,
        action: MixStingerAction::Fallback(MissingMediaFallback::Cut),
    };
    bank.schedule_effect(effect, targets).unwrap();

    let (frame, events) = bank.advance_frame();
    for (target, program, preview) in [(MixId::MAIN, src(2), src(1)), (mix(3), src(6), src(5))] {
        let composed = frame.mix(target).unwrap();
        assert_eq!(composed.transition_kind, None);
        assert_eq!(
            composed.primary,
            MixLayer::Input(match program {
                MixSource::Input(input) => input,
                MixSource::Mix(_) => unreachable!(),
            })
        );
        assert_eq!(
            composed.preview,
            Some(MixLayer::Input(match preview {
                MixSource::Input(input) => input,
                MixSource::Mix(_) => unreachable!(),
            }))
        );
        assert!(events.contains(&MixBankEvent::StingerFallbackApplied {
            mix: target,
            slot,
            fallback: MissingMediaFallback::Cut,
        }));
        assert!(events.contains(&MixBankEvent::ProgramChanged {
            mix: target,
            previous: preview,
            program,
        }));
    }
    assert_eq!(
        events.last(),
        Some(&MixBankEvent::EffectApplied {
            effect,
            targets,
            frame: 0,
        })
    );
}

#[test]
fn stinger_effect_fades_or_keeps_program_when_media_is_missing() {
    let mut bank = bank();
    add_pp(&mut bank, 3, src(5), src(6));
    let slot = StingerSlotId::new(1).unwrap();
    let targets = MixSet::from_mixes([MixId::MAIN, mix(3)]);

    let fade = MixEffect::Stinger {
        slot,
        duration_frames: 4,
        action: MixStingerAction::Fallback(MissingMediaFallback::Fade),
    };
    bank.schedule_effect(fade, targets).unwrap();
    let (frame, events) = bank.advance_frame();
    for target in [MixId::MAIN, mix(3)] {
        let composed = frame.mix(target).unwrap();
        assert_eq!(composed.transition_kind, Some(TransitionKind::Fade));
        assert_eq!((composed.mix_numerator, composed.mix_denominator), (0, 4));
    }
    assert!(events.contains(&MixBankEvent::StingerFallbackApplied {
        mix: MixId::MAIN,
        slot,
        fallback: MissingMediaFallback::Fade,
    }));

    // Settle the fades, then Keep Program leaves every Program untouched.
    for _ in 0..4 {
        bank.advance_frame();
    }
    let programs = [src(2), src(6)];
    let keep = MixEffect::Stinger {
        slot,
        duration_frames: 4,
        action: MixStingerAction::Fallback(MissingMediaFallback::KeepProgram),
    };
    bank.schedule_effect(keep, targets).unwrap();
    let (frame, events) = bank.advance_frame();
    for (target, program) in [MixId::MAIN, mix(3)].into_iter().zip(programs) {
        assert_eq!(
            frame.mix(target).unwrap().primary,
            MixLayer::Input(match program {
                MixSource::Input(input) => input,
                MixSource::Mix(_) => unreachable!(),
            })
        );
        assert!(events.contains(&MixBankEvent::StingerFallbackApplied {
            mix: target,
            slot,
            fallback: MissingMediaFallback::KeepProgram,
        }));
    }
}

#[test]
fn an_unconfigured_stinger_or_short_clip_is_refused_whole() {
    let mut bank = bank();
    let slot = StingerSlotId::new(4).unwrap();
    let targets = MixSet::single(MixId::MAIN);
    assert_eq!(
        bank.schedule_effect(
            MixEffect::Stinger {
                slot,
                duration_frames: 4,
                action: MixStingerAction::Unconfigured,
            },
            targets,
        ),
        Err(MixBankError::UnconfiguredStinger(slot))
    );
    assert_eq!(
        bank.schedule_effect(
            MixEffect::Stinger {
                slot,
                duration_frames: 4,
                action: MixStingerAction::Play {
                    cut_point_frames: 5,
                },
            },
            targets,
        ),
        Err(MixBankError::StingerCutPointOutOfRange {
            slot,
            cut_point_frames: 5,
            duration_frames: 4,
        })
    );
    assert_eq!(bank.pending_effects(), 0);
    let (frame, _) = bank.advance_frame();
    assert_eq!(frame.mix(MixId::MAIN).unwrap().transition_kind, None);
}

#[test]
fn a_stinger_fallback_still_needs_a_preview_bus() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    add_output_only(&mut bank, 3, src(5));
    let slot = StingerSlotId::new(1).unwrap();
    let effect = MixEffect::Stinger {
        slot,
        duration_frames: 4,
        action: MixStingerAction::Fallback(MissingMediaFallback::Cut),
    };
    assert_eq!(
        bank.schedule_effect(effect, MixSet::from_mixes([mix(2), mix(3)])),
        Err(MixBankError::PreviewUnavailable(mix(3)))
    );
    assert_eq!(bank.pending_effects(), 0);
}

#[test]
fn a_mix_overlay_reads_the_upstream_mix_one_frame_late() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    add_pp(&mut bank, 3, src(5), src(6));
    let channel = OverlayChannelId::new(1).unwrap();
    bank.advance_frame();
    bank.schedule_effect(
        MixEffect::OverlayOn {
            channel,
            source: MixSource::Mix(mix(2)),
            duration_frames: 0,
        },
        MixSet::single(mix(3)),
    )
    .unwrap();

    let (frame1, events) = bank.advance_frame();
    assert_eq!(
        frame1.mix(mix(3)).unwrap().overlays[channel.index()],
        Some(MixOverlay {
            source: MixLayer::Mix {
                mix: mix(2),
                frame: 0,
            },
            opacity: u8::MAX,
        })
    );
    assert!(events.contains(&MixBankEvent::OverlayChanged {
        mix: mix(3),
        channel,
        source: Some(MixSource::Mix(mix(2))),
    }));

    // Cut the upstream mix; the overlay still names frame 1, not the new Program.
    bank.apply(MixBankCommand::Cut(mix(2))).unwrap();
    let (frame2, _) = bank.advance_frame();
    assert_eq!(
        frame2.mix(mix(3)).unwrap().overlays[channel.index()],
        Some(MixOverlay {
            source: MixLayer::Mix {
                mix: mix(2),
                frame: 1,
            },
            opacity: u8::MAX,
        })
    );
}

#[test]
fn mix_overlays_participate_in_routing_cycle_checks() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    add_pp(&mut bank, 3, src(5), src(6));
    let channel = OverlayChannelId::new(2).unwrap();
    bank.schedule_effect(
        MixEffect::OverlayOn {
            channel,
            source: MixSource::Mix(mix(2)),
            duration_frames: 0,
        },
        MixSet::single(mix(3)),
    )
    .unwrap();
    bank.advance_frame();

    // Mix 2 cannot now read Mix 3: Mix 3 overlays Mix 2.
    assert_eq!(
        bank.apply(MixBankCommand::SelectPreview {
            mix: mix(2),
            source: MixSource::Mix(mix(3)),
        }),
        Err(MixBankError::RoutingCycle {
            mix: mix(2),
            source: mix(3),
        })
    );
    assert_eq!(
        bank.schedule_effect(
            MixEffect::OverlayOn {
                channel,
                source: MixSource::Mix(mix(3)),
                duration_frames: 0,
            },
            MixSet::single(mix(3)),
        ),
        Err(MixBankError::SelfRoute(mix(3)))
    );
}

#[test]
fn fade_to_black_is_independent_inside_each_mix() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    add_pp(&mut bank, 3, src(5), src(6));

    assert_eq!(
        bank.apply(MixBankCommand::FadeToBlack {
            mix: mix(2),
            target: FadeToBlackTarget::Black,
            duration_frames: 2,
            curve: FadeToBlackCurve::Linear,
        }),
        Ok(vec![MixBankEvent::FadeToBlackStarted {
            mix: mix(2),
            from: fm_switcher::FadeToBlackPosition::LIVE,
            target: FadeToBlackTarget::Black,
            duration_frames: 2,
        }])
    );
    let (frame0, _) = bank.advance_frame();
    assert_eq!(
        frame0.mix(mix(2)).unwrap().fade_to_black.target(),
        FadeToBlackTarget::Black
    );
    assert_eq!(
        frame0.mix(mix(3)).unwrap().fade_to_black.target(),
        FadeToBlackTarget::Live
    );

    let (_, events) = bank.advance_frame();
    assert!(events.iter().any(|event| matches!(
        event,
        MixBankEvent::FadeToBlackCompleted {
            mix: changed,
            target: FadeToBlackTarget::Black,
        } if *changed == mix(2)
    )));

    let (completed_frame, _) = bank.advance_frame();
    let black = completed_frame.mix(mix(2)).unwrap().fade_to_black;
    assert_eq!(
        black.interval_start(),
        fm_switcher::FadeToBlackPosition::BLACK
    );
    assert_eq!(
        black.interval_end(),
        fm_switcher::FadeToBlackPosition::BLACK
    );
    assert_eq!(
        completed_frame.mix(mix(3)).unwrap().fade_to_black,
        fm_switcher::FadeToBlackFrame::LIVE
    );
}

#[test]
fn mix_overlay_channels_fade_in_and_out() {
    let mut bank = bank();
    let channel = OverlayChannelId::new(1).unwrap();
    let target = MixSet::single(MixId::MAIN);
    bank.schedule_effect(
        MixEffect::OverlayOn {
            channel,
            source: src(5),
            duration_frames: 4,
        },
        target,
    )
    .unwrap();

    let (frame0, _) = bank.advance_frame();
    assert_eq!(
        frame0.mix(MixId::MAIN).unwrap().overlays[channel.index()]
            .unwrap()
            .opacity,
        63
    );
    let (frame1, _) = bank.advance_frame();
    assert_eq!(
        frame1.mix(MixId::MAIN).unwrap().overlays[channel.index()]
            .unwrap()
            .opacity,
        127
    );
    let (frame2, _) = bank.advance_frame();
    assert_eq!(
        frame2.mix(MixId::MAIN).unwrap().overlays[channel.index()]
            .unwrap()
            .opacity,
        191
    );
    let (frame3, _) = bank.advance_frame();
    assert_eq!(
        frame3.mix(MixId::MAIN).unwrap().overlays[channel.index()]
            .unwrap()
            .opacity,
        255
    );

    bank.schedule_effect(
        MixEffect::OverlayOff {
            channel,
            duration_frames: 2,
        },
        target,
    )
    .unwrap();
    let (fade0, _) = bank.advance_frame();
    assert_eq!(
        fade0.mix(MixId::MAIN).unwrap().overlays[channel.index()]
            .unwrap()
            .opacity,
        128
    );
    let (fade1, events) = bank.advance_frame();
    assert_eq!(
        fade1.mix(MixId::MAIN).unwrap().overlays[channel.index()]
            .unwrap()
            .opacity,
        0
    );
    assert!(events.contains(&MixBankEvent::OverlayChanged {
        mix: MixId::MAIN,
        channel,
        source: None,
    }));
    let (removed, _) = bank.advance_frame();
    assert_eq!(
        removed.mix(MixId::MAIN).unwrap().overlays[channel.index()],
        None
    );
}

#[test]
fn mix_overlay_fade_duration_is_bounded() {
    let mut bank = bank();
    let channel = OverlayChannelId::new(1).unwrap();
    assert_eq!(
        bank.schedule_effect(
            MixEffect::OverlayOn {
                channel,
                source: src(5),
                duration_frames: fm_switcher::MAX_OVERLAY_TRANSITION_DURATION_FRAMES + 1,
            },
            MixSet::single(MixId::MAIN),
        ),
        Err(MixBankError::InvalidOverlayDuration {
            duration_frames: fm_switcher::MAX_OVERLAY_TRANSITION_DURATION_FRAMES + 1,
            maximum: fm_switcher::MAX_OVERLAY_TRANSITION_DURATION_FRAMES,
        })
    );
    assert_eq!(bank.pending_effects(), 0);
}

#[test]
fn a_mix_t_bar_scrubs_and_commits_only_its_mix() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    add_pp(&mut bank, 3, src(5), src(6));
    let mix_two = mix(2);

    assert_eq!(
        bank.apply(MixBankCommand::StartTBar {
            mix: mix_two,
            kind: TransitionKind::Fade,
        }),
        Ok(vec![MixBankEvent::TBarStarted {
            mix: mix_two,
            kind: TransitionKind::Fade,
            from: src(3),
            to: src(4),
        }])
    );
    let (frame0, _) = bank.advance_frame();
    let t_bar = frame0.mix(mix_two).unwrap();
    assert_eq!(t_bar.primary, MixLayer::Input(input(3)));
    assert_eq!(t_bar.secondary, Some(MixLayer::Input(input(4))));
    assert_eq!(t_bar.transition_kind, Some(TransitionKind::Fade));
    assert_eq!((t_bar.mix_numerator, t_bar.mix_denominator), (0, 10_000));

    bank.apply(MixBankCommand::SetTBarPosition {
        mix: mix_two,
        position: TBarPosition::new(5_000).unwrap(),
    })
    .unwrap();
    let (half, _) = bank.advance_frame();
    assert_eq!(half.mix(mix_two).unwrap().mix_numerator, 5_000);
    assert_eq!(half.mix(mix(3)).unwrap().secondary, None);

    bank.apply(MixBankCommand::SetTBarPosition {
        mix: mix_two,
        position: TBarPosition::new(2_000).unwrap(),
    })
    .unwrap();
    let (reversed, _) = bank.advance_frame();
    assert_eq!(reversed.mix(mix_two).unwrap().mix_numerator, 2_000);

    assert_eq!(
        bank.apply(MixBankCommand::CommitTBar(mix_two)),
        Ok(vec![
            MixBankEvent::ProgramChanged {
                mix: mix_two,
                previous: src(3),
                program: src(4),
            },
            MixBankEvent::TransitionCompleted {
                mix: mix_two,
                kind: TransitionKind::Fade,
                program: src(4),
            },
        ])
    );
    let (committed, _) = bank.advance_frame();
    let t_bar = committed.mix(mix_two).unwrap();
    assert_eq!(t_bar.primary, MixLayer::Input(input(4)));
    assert_eq!(t_bar.secondary, None);
    assert_eq!(t_bar.preview, Some(MixLayer::Input(input(3))));
    assert_eq!(bank.mix(mix_two).unwrap().t_bar_position(), None);
}

#[test]
fn a_mix_t_bar_cancel_and_refusals_leave_state_untouched() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    add_output_only(&mut bank, 3, src(5));
    let mix_two = mix(2);

    assert_eq!(
        bank.apply(MixBankCommand::StartTBar {
            mix: mix(3),
            kind: TransitionKind::Fade,
        }),
        Err(MixBankError::PreviewUnavailable(mix(3)))
    );
    assert_eq!(
        bank.apply(MixBankCommand::SetTBarPosition {
            mix: mix_two,
            position: TBarPosition::new(1_000).unwrap(),
        }),
        Err(MixBankError::NoTBar(mix_two))
    );
    assert_eq!(
        bank.apply(MixBankCommand::CommitTBar(mix_two)),
        Err(MixBankError::NoTBar(mix_two))
    );
    assert_eq!(
        bank.apply(MixBankCommand::StartTBar {
            mix: mix_two,
            kind: TransitionKind::Stinger(StingerSlotId::new(1).unwrap()),
        }),
        Err(MixBankError::UnsupportedManualTransitionKind(mix_two))
    );

    bank.apply(MixBankCommand::StartTBar {
        mix: mix_two,
        kind: TransitionKind::Slide,
    })
    .unwrap();
    assert_eq!(
        bank.apply(MixBankCommand::Transition {
            mix: mix_two,
            kind: TransitionKind::Fade,
            duration_frames: 5,
        }),
        Err(MixBankError::TransitionInProgress(mix_two))
    );
    assert_eq!(
        bank.apply(MixBankCommand::CancelTBar(mix_two)),
        Ok(vec![MixBankEvent::TBarCancelled { mix: mix_two }])
    );
    let (frame, _) = bank.advance_frame();
    let state = frame.mix(mix_two).unwrap();
    assert_eq!(state.primary, MixLayer::Input(input(3)));
    assert_eq!(state.secondary, None);
    assert_eq!(state.preview, Some(MixLayer::Input(input(4))));
}

#[test]
fn mix_audio_follows_program_transitions_and_nested_mixes() {
    let mut bank = bank();
    add_pp(&mut bank, 2, src(3), src(4));
    let (settled, _) = bank.advance_frame();
    let audio = settled.mix(mix(2)).unwrap().audio;
    assert_eq!(audio.primary, MixAudioSource::Input(input(3)));
    assert_eq!(audio.secondary, None);
    assert_eq!((audio.numerator, audio.denominator), (0, 1));

    bank.apply(MixBankCommand::Transition {
        mix: mix(2),
        kind: TransitionKind::Fade,
        duration_frames: 2,
    })
    .unwrap();
    let (first, _) = bank.advance_frame();
    let audio = first.mix(mix(2)).unwrap().audio;
    assert_eq!(audio.primary, MixAudioSource::Input(input(3)));
    assert_eq!(audio.secondary, Some(MixAudioSource::Input(input(4))));
    assert_eq!((audio.numerator, audio.denominator), (0, 2));
    let (second, _) = bank.advance_frame();
    assert_eq!(second.mix(mix(2)).unwrap().audio.numerator, 1);

    add_output_only(&mut bank, 3, MixSource::Mix(mix(2)));
    let (nested, _) = bank.advance_frame();
    assert_eq!(
        nested.mix(mix(3)).unwrap().audio.primary,
        MixAudioSource::Mix {
            mix: mix(2),
            frame: 2,
        }
    );
}

#[test]
fn main_transition_frames_carry_exact_interval_bounds() {
    let mut bank = bank();
    bank.apply(MixBankCommand::Transition {
        mix: MixId::MAIN,
        kind: TransitionKind::Fade,
        duration_frames: 3,
    })
    .unwrap();
    for (expected_start, expected_end) in [(0, 1), (1, 2), (2, 3)] {
        let (frame, _) = bank.advance_frame();
        let main = frame.mix(MixId::MAIN).unwrap();
        assert_eq!(main.primary, MixLayer::Input(input(1)));
        assert_eq!(main.secondary, Some(MixLayer::Input(input(2))));
        assert_eq!(main.mix_numerator, expected_start);
        assert_eq!(main.mix_denominator, 3);
        assert_eq!(main.mix_start_numerator, expected_start);
        assert_eq!(main.mix_end_numerator, expected_end);
        assert_eq!(main.audio.numerator, expected_start);
        assert_eq!(main.audio.denominator, 3);
    }
    let (done, _) = bank.advance_frame();
    let main = done.mix(MixId::MAIN).unwrap();
    assert_eq!(main.primary, MixLayer::Input(input(2)));
    assert_eq!(main.secondary, None);
    assert_eq!(main.transition_kind, None);
    assert_eq!(bank.mix(MixId::MAIN).unwrap().program(), src(2));
    assert_eq!(bank.mix(MixId::MAIN).unwrap().preview(), Some(src(1)));
}

#[test]
fn main_t_bar_scrubs_frames_and_settles_interval_bounds() {
    let mut bank = bank();
    let half = TBarPosition::new(5_000).unwrap();
    bank.apply(MixBankCommand::StartTBar {
        mix: MixId::MAIN,
        kind: TransitionKind::Fade,
    })
    .unwrap();
    let (start, _) = bank.advance_frame();
    let main = start.mix(MixId::MAIN).unwrap();
    assert_eq!((main.mix_start_numerator, main.mix_end_numerator), (0, 0));

    bank.apply(MixBankCommand::SetTBarPosition {
        mix: MixId::MAIN,
        position: half,
    })
    .unwrap();
    let (moved, _) = bank.advance_frame();
    let main = moved.mix(MixId::MAIN).unwrap();
    assert_eq!(
        (main.mix_start_numerator, main.mix_end_numerator),
        (0, 5_000)
    );
    assert_eq!(main.mix_numerator, 5_000);

    let (held, _) = bank.advance_frame();
    let main = held.mix(MixId::MAIN).unwrap();
    assert_eq!(
        (main.mix_start_numerator, main.mix_end_numerator),
        (5_000, 5_000)
    );
    bank.apply(MixBankCommand::CancelTBar(MixId::MAIN)).unwrap();
}

#[test]
fn main_stinger_t_bar_scrubs_clip_frames() {
    let mut bank = bank();
    let slot = StingerSlotId::new(3).unwrap();
    bank.apply(MixBankCommand::StartStingerTBar {
        mix: MixId::MAIN,
        slot,
        clip_frames: 5,
    })
    .unwrap();
    bank.apply(MixBankCommand::SetTBarPosition {
        mix: MixId::MAIN,
        position: TBarPosition::new(5_000).unwrap(),
    })
    .unwrap();
    let (frame, _) = bank.advance_frame();
    let main = frame.mix(MixId::MAIN).unwrap();
    assert_eq!(main.transition_kind, Some(TransitionKind::Stinger(slot)));
    assert_eq!(main.mix_numerator, 2);
    assert_eq!(main.mix_denominator, 5);
    assert_eq!(main.mix_start_numerator, 0);
    assert_eq!(main.mix_end_numerator, 2);
    assert_eq!(main.audio.numerator, 2);
    assert_eq!(main.audio.denominator, 5);

    let (held, _) = bank.advance_frame();
    let main = held.mix(MixId::MAIN).unwrap();
    assert_eq!((main.mix_start_numerator, main.mix_end_numerator), (2, 2));
    assert_eq!(
        bank.apply(MixBankCommand::StartStingerTBar {
            mix: MixId::MAIN,
            slot,
            clip_frames: 0,
        }),
        Err(MixBankError::TransitionInProgress(MixId::MAIN))
    );
}

#[test]
fn bank_preserves_main_when_adopting_into_rebuilt_secondaries() {
    let mut source = bank();
    source
        .apply(MixBankCommand::SelectPreview {
            mix: MixId::MAIN,
            source: src(3),
        })
        .unwrap();
    source
        .apply(MixBankCommand::Transition {
            mix: MixId::MAIN,
            kind: TransitionKind::Slide,
            duration_frames: 4,
        })
        .unwrap();
    source
        .apply(MixBankCommand::FadeToBlack {
            mix: MixId::MAIN,
            target: FadeToBlackTarget::Black,
            duration_frames: 2,
            curve: FadeToBlackCurve::Linear,
        })
        .unwrap();
    source.advance_frame();
    let mut expected = source.clone();
    let (expected_frame, _) = expected.advance_frame();

    let mut rebuilt = bank();
    add_pp(&mut rebuilt, 2, src(4), src(5));
    rebuilt.adopt_main(&source);
    let (frame, _) = rebuilt.advance_frame();
    assert_eq!(frame.mix(MixId::MAIN), expected_frame.mix(MixId::MAIN));
    let main = frame.mix(MixId::MAIN).unwrap();
    assert_eq!(main.transition_kind, Some(TransitionKind::Slide));
    assert_eq!(main.fade_to_black.target(), FadeToBlackTarget::Black);
    assert!(rebuild_has_mix(&rebuilt, 2));
}

fn rebuild_has_mix(bank: &MixBank, number: u8) -> bool {
    bank.mix(mix(number)).is_some()
}

#[test]
fn restored_main_fade_and_t_bar_keep_idle_endpoints() {
    let mut bank = bank();
    bank.restore_main_fade_to_black(true);
    bank.restore_main_t_bar(
        TransitionKind::Fade,
        TBarPosition::new(2_500).unwrap(),
        TBarPosition::new(2_500).unwrap(),
        0,
    )
    .unwrap();
    let (frame, _) = bank.advance_frame();
    let main = frame.mix(MixId::MAIN).unwrap();
    assert_eq!(main.fade_to_black.target(), FadeToBlackTarget::Black);
    assert_eq!(
        main.fade_to_black.interval_start().numerator(),
        u32::from(u16::MAX)
    );
    assert_eq!(main.mix_start_numerator, 2_500);
    assert_eq!(main.mix_end_numerator, 2_500);
}

#[test]
fn main_rich_overlay_transition_motion_and_queue() {
    let mut bank = bank();
    let channel = OverlayChannelId::new(2).unwrap();
    bank.configure_main_overlay_transition(channel, OverlayTransitionKind::Wipe, 3)
        .unwrap();
    bank.configure_main_overlay_appearance(
        channel,
        OverlayPositionPreset::TopRight,
        OverlayBorderPreset::ThinWhite,
    );
    bank.set_main_overlay_output_inclusion(
        channel,
        fm_types::OutputId::new(NonZeroU128::new(8).unwrap()),
        true,
    );
    bank.queue_main_overlay(channel, input(6)).unwrap();
    bank.request_main_overlay_take(channel, input(5));

    let overlay = bank.main_overlay(channel);
    assert_eq!(overlay.source(), Some(input(5)));
    assert!(overlay.is_active());
    assert_eq!(overlay.opacity(), u8::MAX);
    assert_eq!(overlay.transition(), OverlayTransitionKind::Wipe);
    assert_eq!(overlay.duration_frames(), 3);
    assert_eq!(overlay.position(), OverlayPositionPreset::TopRight);
    assert_eq!(overlay.border(), OverlayBorderPreset::ThinWhite);
    assert_eq!(overlay.queued_sources(), &[input(6)]);
    assert!(overlay.is_included_in(fm_types::OutputId::new(NonZeroU128::new(8).unwrap())));
    assert_eq!(
        overlay.motion(),
        Some(OverlayMotion {
            kind: OverlayTransitionKind::Wipe,
            entering: true,
            numerator: 0,
            denominator: 3,
        })
    );

    let (frame, _) = bank.advance_frame();
    assert_eq!(
        frame.mix(MixId::MAIN).unwrap().overlays[channel.index()],
        Some(MixOverlay {
            source: MixLayer::Input(input(5)),
            opacity: u8::MAX,
        })
    );
    assert_eq!(bank.main_overlay(channel).motion().unwrap().numerator, 1);
    bank.advance_frame();
    assert_eq!(bank.main_overlay(channel).motion().unwrap().numerator, 2);
    bank.advance_frame();
    assert_eq!(bank.main_overlay(channel).motion(), None);
    assert!(bank.main_overlay(channel).is_active());

    assert_eq!(bank.request_main_overlay_take_next(channel), Ok(input(6)));
    assert!(bank.main_overlay(channel).queued_sources().is_empty());
    assert_eq!(
        bank.main_overlay(channel).motion().unwrap().kind,
        OverlayTransitionKind::Wipe
    );
    assert_eq!(
        bank.request_main_overlay_take_next(channel),
        Err(MixBankError::OverlayQueueEmpty(channel))
    );
}

#[test]
fn main_rich_overlay_queue_bounds_off_after_and_hold() {
    let mut full = bank();
    let channel = OverlayChannelId::new(4).unwrap();
    for _ in 0..MAX_OVERLAY_QUEUE_DEPTH {
        full.queue_main_overlay(channel, input(5)).unwrap();
    }
    assert_eq!(
        full.queue_main_overlay(channel, input(5)),
        Err(MixBankError::OverlayQueueFull {
            channel,
            maximum: MAX_OVERLAY_QUEUE_DEPTH,
        })
    );

    let mut holding = bank();
    holding.request_main_overlay_take(channel, input(5));
    holding.request_main_overlay_off_after(channel, 2);
    let (first, _) = holding.advance_frame();
    assert!(holding.main_overlay(channel).is_active());
    assert_eq!(holding.main_overlay(channel).opacity(), u8::MAX);
    assert!(first.mix(MixId::MAIN).unwrap().overlays[channel.index()].is_some());
    holding.advance_frame();
    let (settled, _) = holding.advance_frame();
    assert!(!holding.main_overlay(channel).is_active());
    assert_eq!(holding.main_overlay(channel).opacity(), 0);
    assert!(settled.mix(MixId::MAIN).unwrap().overlays[channel.index()].is_none());
}
