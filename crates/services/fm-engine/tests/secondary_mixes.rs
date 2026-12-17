//! IN-023: secondary mixes are undoable project edits in the engine.

use core::num::NonZeroU128;

use fm_clock::ClockDomainId;
use fm_command::{CommandEnvelope, IdempotencyKey};
use fm_engine::{Engine, EngineCommand, EngineCommandKind, ShowState};
use fm_model::{MixNumber, SecondaryMixConfig, SecondaryMixSource};
use fm_types::{FrameRate, InputId};

fn id(value: u128) -> NonZeroU128 {
    NonZeroU128::new(value).unwrap()
}

fn input(value: u128) -> InputId {
    InputId::new(id(value))
}

fn mix(value: u8) -> MixNumber {
    MixNumber::new(value).unwrap()
}

fn engine() -> Engine {
    let show = ShowState::new(
        "mixes",
        vec![(input(1), "Camera".into()), (input(2), "Guest".into())],
        input(1),
        input(2),
    )
    .unwrap();
    Engine::new(
        show,
        FrameRate::new(25, 1).unwrap(),
        ClockDomainId::new(id(700)),
    )
}

fn execute(engine: &mut Engine, key: &str, command: EngineCommand) -> bool {
    engine
        .execute(
            CommandEnvelope::new(format!("command-{key}"), IdempotencyKey::new(key), command),
            0,
        )
        .unwrap()
        .receipt
        .accepted()
        .is_some()
}

fn config() -> SecondaryMixConfig {
    SecondaryMixConfig::output_only(mix(2), "Clean", SecondaryMixSource::Input(input(2)))
}

fn preview_config() -> SecondaryMixConfig {
    SecondaryMixConfig::preview_program(
        mix(2),
        "Clean",
        SecondaryMixSource::Input(input(1)),
        SecondaryMixSource::Input(input(2)),
    )
}

fn mix_frame(frame: &fm_engine::FrameResult) -> &fm_switcher::MixFrame {
    frame
        .secondary_mixes
        .mix(fm_switcher::MixId::new(2).unwrap())
        .expect("mix 2 is configured")
}

#[test]
fn a_cut_moves_a_live_secondary_mix() {
    use fm_switcher::MixLayer;

    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "set",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: Some(Box::new(preview_config())),
        },
    ));
    let first = engine.tick().unwrap();
    assert_eq!(mix_frame(&first).primary, MixLayer::Input(input(1)));
    assert_eq!(mix_frame(&first).preview, Some(MixLayer::Input(input(2))));
    assert_eq!(
        mix_frame(&first).audio.primary,
        fm_switcher::MixAudioSource::Input(input(1))
    );
    assert_eq!(mix_frame(&first).audio.secondary, None);
    assert_eq!(
        mix_frame(&first).primary,
        engine
            .secondary_mix_frame()
            .mix(fm_switcher::MixId::new(2).unwrap())
            .unwrap()
            .primary
    );

    engine.cut_secondary_mix(mix(2)).unwrap();
    let second = engine.tick().unwrap();
    assert_eq!(mix_frame(&second).primary, MixLayer::Input(input(2)));
    assert_eq!(mix_frame(&second).preview, Some(MixLayer::Input(input(1))));
    assert_eq!(
        engine
            .secondary_mix_frame()
            .mix(fm_switcher::MixId::new(2).unwrap())
            .unwrap()
            .primary,
        MixLayer::Input(input(2))
    );
}

#[test]
fn a_timed_secondary_mix_transition_completes() {
    use fm_switcher::{MixLayer, TransitionKind};

    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "set",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: Some(Box::new(preview_config())),
        },
    ));
    engine.tick().unwrap();
    engine
        .transition_secondary_mix(mix(2), TransitionKind::Fade, 2)
        .unwrap();

    let mut program = MixLayer::Input(input(1));
    for _ in 0..6 {
        let frame = engine.tick().unwrap();
        program = mix_frame(&frame).primary;
        if program == MixLayer::Input(input(2)) {
            break;
        }
    }
    assert_eq!(program, MixLayer::Input(input(2)));
}

#[test]
fn a_live_cut_command_moves_the_engine_bank() {
    use fm_switcher::MixLayer;

    assert_eq!(
        EngineCommand::SecondaryMixCut { number: mix(2) }.kind(),
        EngineCommandKind::LiveOperation
    );
    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "set",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: Some(Box::new(preview_config())),
        },
    ));
    engine.tick().unwrap();
    assert!(execute(
        &mut engine,
        "cut",
        EngineCommand::SecondaryMixCut { number: mix(2) },
    ));
    let frame = engine.tick().unwrap();
    assert_eq!(mix_frame(&frame).primary, MixLayer::Input(input(2)));
}

#[test]
fn a_live_transition_command_is_accepted_and_completes() {
    use fm_switcher::{MixLayer, TransitionKind};

    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "set",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: Some(Box::new(preview_config())),
        },
    ));
    engine.tick().unwrap();
    assert!(execute(
        &mut engine,
        "transition",
        EngineCommand::SecondaryMixTransition {
            number: mix(2),
            kind: TransitionKind::Fade,
            duration_frames: 2,
        },
    ));
    let mut program = MixLayer::Input(input(1));
    for _ in 0..6 {
        let frame = engine.tick().unwrap();
        program = mix_frame(&frame).primary;
        if program == MixLayer::Input(input(2)) {
            break;
        }
    }
    assert_eq!(program, MixLayer::Input(input(2)));
}

#[test]
fn a_live_cut_of_an_unknown_mix_is_refused_atomically() {
    let mut engine = engine();
    let before = engine.secondary_mix_frame().clone();
    let outcome = engine.execute(
        CommandEnvelope::new(
            "command-cut-unknown",
            IdempotencyKey::new("cut-unknown"),
            EngineCommand::SecondaryMixCut { number: mix(9) },
        ),
        0,
    );
    assert!(outcome.is_err());
    assert_eq!(engine.secondary_mix_frame(), &before);
}

#[test]
fn a_secondary_mix_is_a_project_edit_that_undoes_to_nothing() {
    assert_eq!(
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: None,
        }
        .kind(),
        EngineCommandKind::ProjectEdit
    );
    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "set",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: Some(Box::new(config())),
        },
    ));
    assert_eq!(
        engine.show().secondary_mix(mix(2)).unwrap().program,
        SecondaryMixSource::Input(input(2))
    );

    assert!(execute(
        &mut engine,
        "undo",
        EngineCommand::Undo {
            expected_edit: None,
        },
    ));
    assert!(engine.show().secondary_mix(mix(2)).is_none());

    assert!(execute(
        &mut engine,
        "redo",
        EngineCommand::Redo {
            expected_edit: None,
        },
    ));
    assert!(engine.show().secondary_mix(mix(2)).is_some());

    assert!(execute(
        &mut engine,
        "clear",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: None,
        },
    ));
    assert!(engine.show().secondary_mix(mix(2)).is_none());
}

#[test]
fn an_invalid_secondary_mix_is_refused_without_changing_the_show() {
    let mut engine = engine();
    assert!(!execute(
        &mut engine,
        "bad",
        EngineCommand::SetSecondaryMix {
            number: mix(3),
            config: Some(Box::new(SecondaryMixConfig::output_only(
                mix(3),
                "Broken",
                SecondaryMixSource::Input(input(99)),
            ))),
        },
    ));
    assert!(engine.show().secondary_mix(mix(3)).is_none());
}

#[test]
fn a_mix_referenced_by_another_cannot_be_removed_first() {
    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "set-source",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: Some(Box::new(config())),
        },
    ));
    assert!(execute(
        &mut engine,
        "set-reader",
        EngineCommand::SetSecondaryMix {
            number: mix(3),
            config: Some(Box::new(SecondaryMixConfig::output_only(
                mix(3),
                "Reader",
                SecondaryMixSource::Mix(mix(2)),
            ))),
        },
    ));
    assert!(!execute(
        &mut engine,
        "remove-source",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: None,
        },
    ));
    assert!(engine.show().secondary_mix(mix(2)).is_some());
    assert!(execute(
        &mut engine,
        "remove-reader",
        EngineCommand::SetSecondaryMix {
            number: mix(3),
            config: None,
        },
    ));
    assert!(execute(
        &mut engine,
        "remove-source-now",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: None,
        },
    ));
    assert!(engine.show().secondary_mix(mix(2)).is_none());
}

#[test]
fn a_secondary_mix_fades_to_black_and_back_independently() {
    use fm_switcher::{FadeToBlackPosition, FadeToBlackTarget};

    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "set",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: Some(Box::new(preview_config())),
        },
    ));
    engine.tick().unwrap();

    assert!(execute(
        &mut engine,
        "black",
        EngineCommand::SecondaryMixFadeToBlack {
            number: mix(2),
            active: true,
            duration_frames: 2,
        },
    ));
    let first = engine.tick().unwrap();
    assert_eq!(
        mix_frame(&first).fade_to_black.target(),
        FadeToBlackTarget::Black
    );
    engine.tick().unwrap();
    let black = engine.tick().unwrap();
    let frame = mix_frame(&black).fade_to_black;
    assert_eq!(frame.interval_start(), FadeToBlackPosition::BLACK);
    assert_eq!(frame.interval_end(), FadeToBlackPosition::BLACK);

    assert!(execute(
        &mut engine,
        "live",
        EngineCommand::SecondaryMixFadeToBlack {
            number: mix(2),
            active: false,
            duration_frames: 2,
        },
    ));
    let first = engine.tick().unwrap();
    assert_eq!(
        mix_frame(&first).fade_to_black.target(),
        FadeToBlackTarget::Live
    );
    engine.tick().unwrap();
    let live = engine.tick().unwrap();
    assert_eq!(
        mix_frame(&live).fade_to_black,
        fm_switcher::FadeToBlackFrame::LIVE
    );
}

#[test]
fn a_mix_overlay_fades_in_through_the_engine_bank() {
    use fm_switcher::OverlayChannelId;
    use fm_switcher::{MixEffect, MixSet};

    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "set",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: Some(Box::new(preview_config())),
        },
    ));
    engine.tick().unwrap();
    let channel = OverlayChannelId::new(1).unwrap();
    engine
        .schedule_mix_effect(
            MixEffect::OverlayOn {
                channel,
                source: fm_switcher::MixSource::Input(input(2)),
                duration_frames: 2,
            },
            MixSet::single(fm_switcher::MixId::new(2).unwrap()),
        )
        .unwrap();

    let first = engine.tick().unwrap();
    let fade = mix_frame(&first).overlays[channel.index()].expect("the overlay is fading in");
    assert_eq!(fade.opacity, 127);
    let settled = engine.tick().unwrap();
    assert_eq!(
        mix_frame(&settled).overlays[channel.index()]
            .expect("the overlay is visible")
            .opacity,
        255
    );
}

#[test]
fn a_secondary_mix_t_bar_scrubs_and_commits() {
    use fm_switcher::{TBarPosition, TransitionKind};

    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "set",
        EngineCommand::SetSecondaryMix {
            number: mix(2),
            config: Some(Box::new(preview_config())),
        },
    ));
    engine.tick().unwrap();

    engine
        .start_secondary_mix_t_bar(mix(2), TransitionKind::Fade)
        .unwrap();
    let start = engine.tick().unwrap();
    let t_bar = mix_frame(&start);
    assert_eq!(
        t_bar.secondary,
        Some(fm_switcher::MixLayer::Input(input(2)))
    );
    assert_eq!(t_bar.mix_numerator, 0);
    assert_eq!(t_bar.mix_denominator, u32::from(TBarPosition::MAX));

    engine
        .set_secondary_mix_t_bar_position(mix(2), TBarPosition::new(5_000).unwrap())
        .unwrap();
    let half = engine.tick().unwrap();
    assert_eq!(mix_frame(&half).mix_numerator, 5_000);

    engine.commit_secondary_mix_t_bar(mix(2)).unwrap();
    let committed = engine.tick().unwrap();
    let t_bar = mix_frame(&committed);
    assert_eq!(t_bar.primary, fm_switcher::MixLayer::Input(input(2)));
    assert_eq!(t_bar.secondary, None);
    assert_eq!(t_bar.preview, Some(fm_switcher::MixLayer::Input(input(1))));

    engine
        .start_secondary_mix_t_bar(mix(2), TransitionKind::Slide)
        .unwrap();
    engine.cancel_secondary_mix_t_bar(mix(2)).unwrap();
    let cancelled = engine.tick().unwrap();
    assert_eq!(
        mix_frame(&cancelled).primary,
        fm_switcher::MixLayer::Input(input(2))
    );
}
#[test]
fn main_mix_frame_tracks_the_live_program_transition() {
    use fm_switcher::{MixAudioSource, MixId, MixLayer, TransitionKind};

    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "main-fade",
        EngineCommand::Fade { duration_frames: 3 },
    ));
    let mut saw_transition = false;
    for _ in 0..5 {
        let frame = engine.tick().unwrap();
        let main = frame
            .secondary_mixes
            .mix(MixId::MAIN)
            .expect("Main is permanent");
        assert_eq!(main.primary, MixLayer::Input(frame.program.primary));
        assert_eq!(main.secondary, frame.program.secondary.map(MixLayer::Input));
        assert_eq!(main.transition_kind, frame.program.transition_kind);
        assert_eq!(main.mix_numerator, frame.program.mix_numerator);
        assert_eq!(main.mix_denominator, frame.program.mix_denominator);
        assert_eq!(main.mix_start_numerator, frame.program.mix_start_numerator);
        assert_eq!(main.mix_end_numerator, frame.program.mix_end_numerator);
        assert_eq!(
            main.audio.primary,
            MixAudioSource::Input(frame.program.primary)
        );
        assert_eq!(
            main.audio.secondary,
            frame.program.secondary.map(MixAudioSource::Input)
        );
        assert_eq!(main.audio.numerator, frame.program.mix_numerator);
        assert_eq!(main.audio.denominator, frame.program.mix_denominator);
        assert_eq!(
            frame.secondary_mixes.main_program_frame(),
            Some(frame.program)
        );
        if frame.program.transition_kind == Some(TransitionKind::Fade) {
            saw_transition = true;
        }
    }
    assert!(saw_transition);
}

#[test]
fn main_mix_is_the_interactive_preview_cut_and_transition_state() {
    use fm_switcher::{MixId, MixLayer, TransitionKind};

    let show = ShowState::new(
        "mixes",
        vec![
            (input(1), "Camera".into()),
            (input(2), "Guest".into()),
            (input(3), "Remote".into()),
        ],
        input(1),
        input(2),
    )
    .unwrap();
    let mut engine = Engine::new(
        show,
        FrameRate::new(25, 1).unwrap(),
        ClockDomainId::new(id(701)),
    );
    let first = engine.tick().unwrap();
    let main = first.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(main.primary, MixLayer::Input(input(1)));
    assert_eq!(main.preview, Some(MixLayer::Input(input(2))));

    assert!(execute(
        &mut engine,
        "preview-3",
        EngineCommand::SelectPreview(input(3)),
    ));
    let selected = engine.tick().unwrap();
    let main = selected.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(main.primary, MixLayer::Input(input(1)));
    assert_eq!(main.preview, Some(MixLayer::Input(input(3))));

    assert!(execute(&mut engine, "cut-3", EngineCommand::Cut));
    let cut = engine.tick().unwrap();
    let main = cut.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(main.primary, MixLayer::Input(input(3)));
    assert_eq!(main.preview, Some(MixLayer::Input(input(1))));

    assert!(execute(
        &mut engine,
        "fade-2",
        EngineCommand::Fade { duration_frames: 2 },
    ));
    for (start, end) in [(0, 1), (1, 2)] {
        let frame = engine.tick().unwrap();
        let main = frame.secondary_mixes.mix(MixId::MAIN).unwrap();
        assert_eq!(main.transition_kind, Some(TransitionKind::Fade));
        assert_eq!(
            (main.mix_start_numerator, main.mix_end_numerator),
            (start, end)
        );
        assert_eq!(
            frame.secondary_mixes.main_program_frame(),
            Some(frame.program)
        );
    }
    let settled = engine.tick().unwrap();
    let main = settled.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(main.primary, MixLayer::Input(input(1)));
    assert_eq!(main.preview, Some(MixLayer::Input(input(3))));
    assert_eq!(main.transition_kind, None);
}

#[test]
fn main_mix_owns_fade_to_black_and_manual_transition_intervals() {
    use fm_engine::{EngineManualTransitionKind, EngineManualTransitionPosition};
    use fm_switcher::{FadeToBlackPosition, FadeToBlackTarget, MixId, MixLayer, TransitionKind};

    let mut engine = engine();
    assert!(execute(
        &mut engine,
        "black",
        EngineCommand::FadeToBlack {
            active: true,
            duration_frames: 2,
        },
    ));
    let first = engine.tick().unwrap();
    let main = first.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(main.fade_to_black, first.fade_to_black);
    assert_eq!(main.fade_to_black.target(), FadeToBlackTarget::Black);
    engine.tick().unwrap();
    let black = engine.tick().unwrap();
    let main = black.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(main.fade_to_black, black.fade_to_black);
    assert_eq!(
        main.fade_to_black.interval_start(),
        FadeToBlackPosition::BLACK
    );

    assert!(execute(
        &mut engine,
        "live",
        EngineCommand::FadeToBlack {
            active: false,
            duration_frames: 2,
        },
    ));
    engine.tick().unwrap();
    engine.tick().unwrap();
    let live = engine.tick().unwrap();
    let main = live.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(main.fade_to_black, fm_switcher::FadeToBlackFrame::LIVE);

    assert!(execute(
        &mut engine,
        "manual-fade",
        EngineCommand::StartManualTransition {
            kind: EngineManualTransitionKind::Fade,
        },
    ));
    let started = engine.tick().unwrap();
    let main = started.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(main.transition_kind, Some(TransitionKind::Fade));
    assert_eq!((main.mix_start_numerator, main.mix_end_numerator), (0, 0));

    assert!(execute(
        &mut engine,
        "manual-position",
        EngineCommand::SetManualTransitionPosition {
            position: EngineManualTransitionPosition::new(5_000).unwrap(),
        },
    ));
    let moved = engine.tick().unwrap();
    let main = moved.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(
        (main.mix_start_numerator, main.mix_end_numerator),
        (0, 5_000)
    );
    assert_eq!(
        (
            moved.program.mix_start_numerator,
            moved.program.mix_end_numerator
        ),
        (0, 5_000)
    );
    assert_eq!(
        moved.secondary_mixes.main_program_frame(),
        Some(moved.program)
    );

    assert!(execute(
        &mut engine,
        "manual-commit",
        EngineCommand::CommitManualTransition,
    ));
    let committed = engine.tick().unwrap();
    let main = committed.secondary_mixes.mix(MixId::MAIN).unwrap();
    assert_eq!(main.primary, MixLayer::Input(input(2)));
    assert_eq!(main.secondary, None);
    assert_eq!(main.preview, Some(MixLayer::Input(input(1))));
    assert_eq!(main.transition_kind, None);
}

#[test]
fn main_mix_frame_carries_interactive_overlay_state() {
    use fm_switcher::{MixId, MixLayer, OverlayChannelId};

    let mut engine = engine();
    let channel = OverlayChannelId::new(1).unwrap();
    assert!(execute(
        &mut engine,
        "take-overlay",
        EngineCommand::TakeOverlay {
            channel,
            source: input(2),
        },
    ));
    let taken = engine.tick().unwrap();
    let main = taken.secondary_mixes.mix(MixId::MAIN).unwrap();
    let overlay = main.overlays[channel.index()].expect("Main carries the live overlay");
    assert_eq!(overlay.source, MixLayer::Input(input(2)));
    assert_eq!(overlay.opacity, u8::MAX);

    assert!(execute(
        &mut engine,
        "off-overlay",
        EngineCommand::OverlayOff { channel },
    ));
    let off = engine.tick().unwrap();
    assert!(off.secondary_mixes.mix(MixId::MAIN).unwrap().overlays[channel.index()].is_none());
}

#[test]
#[allow(clippy::too_many_lines)] // motion, queue, appearance, and off timings in one scenario
fn main_overlays_own_motion_queue_appearance_and_off_timings() {
    use fm_switcher::{
        MixId, MixLayer, OverlayBorderPreset, OverlayChannelId, OverlayMotion,
        OverlayPositionPreset, OverlayTransitionKind,
    };

    let mut engine = engine();
    let channel = OverlayChannelId::new(2).unwrap();
    for (key, command) in [
        (
            "overlay-transition",
            EngineCommand::ConfigureOverlayTransition {
                channel,
                transition: OverlayTransitionKind::Wipe,
                duration_frames: 3,
            },
        ),
        (
            "overlay-appearance",
            EngineCommand::ConfigureOverlayAppearance {
                channel,
                position: OverlayPositionPreset::TopRight,
                border: OverlayBorderPreset::ThinWhite,
            },
        ),
        (
            "overlay-queue",
            EngineCommand::QueueOverlay {
                channel,
                source: input(1),
            },
        ),
    ] {
        assert!(execute(&mut engine, key, command));
    }
    let configured = engine.tick().unwrap();
    assert_eq!(
        configured.overlays[channel.index()].queued_sources(),
        &[input(1)]
    );

    assert!(execute(
        &mut engine,
        "overlay-take",
        EngineCommand::TakeOverlay {
            channel,
            source: input(2),
        },
    ));
    let first = engine.tick().unwrap();
    let overlay = &first.overlays[channel.index()];
    assert_eq!(overlay.source(), Some(input(2)));
    assert!(overlay.is_active());
    assert_eq!(overlay.position(), OverlayPositionPreset::TopRight);
    assert_eq!(overlay.border(), OverlayBorderPreset::ThinWhite);
    assert_eq!(overlay.queued_sources(), &[input(1)]);
    assert_eq!(
        overlay.motion(),
        Some(OverlayMotion {
            kind: OverlayTransitionKind::Wipe,
            entering: true,
            numerator: 0,
            denominator: 3,
        })
    );
    assert_eq!(
        first.secondary_mixes.mix(MixId::MAIN).unwrap().overlays[channel.index()],
        Some(fm_switcher::MixOverlay {
            source: MixLayer::Input(input(2)),
            opacity: u8::MAX,
        })
    );
    assert_eq!(
        engine
            .secondary_mix_frame()
            .mix(MixId::MAIN)
            .unwrap()
            .overlays[channel.index()]
        .unwrap()
        .source,
        MixLayer::Input(input(2))
    );
    let second = engine.tick().unwrap();
    assert_eq!(
        second.overlays[channel.index()].motion().unwrap().numerator,
        1
    );
    let third = engine.tick().unwrap();
    assert_eq!(
        third.overlays[channel.index()].motion().unwrap().numerator,
        2
    );
    let settled = engine.tick().unwrap();
    assert_eq!(settled.overlays[channel.index()].motion(), None);
    assert!(settled.overlays[channel.index()].is_active());

    assert!(execute(
        &mut engine,
        "overlay-next",
        EngineCommand::TakeNextOverlay { channel },
    ));
    let next = engine.tick().unwrap();
    let overlay = &next.overlays[channel.index()];
    assert_eq!(overlay.source(), Some(input(1)));
    assert!(overlay.queued_sources().is_empty());
    assert_eq!(overlay.motion().unwrap().kind, OverlayTransitionKind::Wipe);

    assert!(execute(
        &mut engine,
        "overlay-off",
        EngineCommand::OverlayOff { channel },
    ));
    let leaving = engine.tick().unwrap();
    let motion = leaving.overlays[channel.index()].motion().unwrap();
    assert!(!motion.entering);
    for _ in 0..3 {
        engine.tick().unwrap();
    }
    let gone = engine.tick().unwrap();
    assert!(!gone.overlays[channel.index()].is_active());
    assert_eq!(gone.overlays[channel.index()].motion(), None);
    assert!(gone.secondary_mixes.mix(MixId::MAIN).unwrap().overlays[channel.index()].is_none());
}
