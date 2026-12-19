//! SW-018, Protocol 2.197: a live scene flatten-mode edit is a padlocked,
//! undoable project edit with an exact inverse and a durable event.

use core::num::NonZeroU128;

use fm_clock::ClockDomainId;
use fm_command::{CommandEnvelope, IdempotencyKey, RefusalReason, RejectionCode};
use fm_engine::{
    EditLockScope, EditRejectionKind, Engine, EngineCommand, EngineCommandKind,
    EngineCommandOutcome, EngineEvent, ShowState,
};
use fm_model::{Rgba8, Scene, SceneAnimation, SceneFlattenMode};
use fm_types::{FrameRate, InputId, SceneId};

fn nonzero(value: u128) -> NonZeroU128 {
    NonZeroU128::new(value).unwrap()
}

fn input(value: u128) -> InputId {
    InputId::new(nonzero(value))
}

fn scene_id(value: u128) -> SceneId {
    SceneId::new(nonzero(value))
}

fn scene(id: u128) -> Scene {
    Scene {
        id: scene_id(id),
        name: format!("Scene {id}"),
        background: Rgba8::OPAQUE_BLACK,
        layers: Vec::new(),
        animation: SceneAnimation::default(),
    }
}

fn engine() -> Engine {
    let mut show = ShowState::new(
        "flatten",
        vec![
            (input(1), "Program".into()),
            (input(2), "Preview".into()),
            (input(3), "Scene input".into()),
        ],
        input(1),
        input(2),
    )
    .unwrap();
    // Input 3 shows scene 1; scene 2 is registered without an input.
    show.set_scene_input(input(3), scene(1), 1_920, 1_080)
        .unwrap();
    show.set_scene(scene(2), 1_920, 1_080);
    Engine::new(
        show,
        FrameRate::new(25, 1).unwrap(),
        ClockDomainId::new(nonzero(100)),
    )
}

fn execute(engine: &mut Engine, key: &str, command: EngineCommand) -> EngineCommandOutcome {
    engine
        .execute(
            CommandEnvelope::new(format!("command-{key}"), IdempotencyKey::new(key), command),
            0,
        )
        .unwrap()
}

fn set(scene: u128, mode: SceneFlattenMode) -> EngineCommand {
    EngineCommand::SetSceneFlatten {
        scene: scene_id(scene),
        mode,
    }
}

#[test]
fn scene_flatten_is_an_undoable_project_edit_with_a_durable_event() {
    assert_eq!(
        set(1, SceneFlattenMode::Precompose).kind(),
        EngineCommandKind::ProjectEdit
    );
    let mut engine = engine();
    assert_eq!(
        engine.show().scene(scene_id(1)).unwrap().flatten,
        SceneFlattenMode::Auto
    );
    assert_eq!(
        engine.show().scene(scene_id(2)).unwrap().flatten,
        SceneFlattenMode::Auto
    );

    let outcome = execute(&mut engine, "set", set(1, SceneFlattenMode::Precompose));
    assert!(
        outcome.receipt.accepted().is_some(),
        "{:?}",
        outcome.receipt
    );
    assert_eq!(outcome.events.len(), 1);
    assert_eq!(
        outcome.events[0].payload,
        EngineEvent::SceneFlattenChanged {
            scene: scene_id(1),
            mode: SceneFlattenMode::Precompose,
        }
    );
    assert_eq!(
        engine.show().scene(scene_id(1)).unwrap().flatten,
        SceneFlattenMode::Precompose
    );

    let outcome = execute(
        &mut engine,
        "undo",
        EngineCommand::Undo {
            expected_edit: None,
        },
    );
    assert!(outcome.receipt.accepted().is_some());
    assert_eq!(outcome.events.len(), 1);
    assert_eq!(
        outcome.events[0].payload,
        EngineEvent::SceneFlattenChanged {
            scene: scene_id(1),
            mode: SceneFlattenMode::Auto,
        }
    );
    assert_eq!(
        engine.show().scene(scene_id(1)).unwrap().flatten,
        SceneFlattenMode::Auto
    );

    let outcome = execute(
        &mut engine,
        "redo",
        EngineCommand::Redo {
            expected_edit: None,
        },
    );
    assert!(outcome.receipt.accepted().is_some());
    assert_eq!(outcome.events.len(), 1);
    assert_eq!(
        outcome.events[0].payload,
        EngineEvent::SceneFlattenChanged {
            scene: scene_id(1),
            mode: SceneFlattenMode::Precompose,
        }
    );
    assert_eq!(
        engine.show().scene(scene_id(1)).unwrap().flatten,
        SceneFlattenMode::Precompose
    );
}

#[test]
fn scene_flatten_refuses_unknown_scenes_and_obeys_padlocks() {
    let mut engine = engine();
    let outcome = execute(
        &mut engine,
        "unknown",
        set(99, SceneFlattenMode::Precompose),
    );
    let rejection = &outcome
        .receipt
        .rejected()
        .expect("unknown scene refused")
        .rejection;
    assert_eq!(rejection.code, RejectionCode::NotFound);
    assert!(rejection.message.contains("scene 99"));
    assert_eq!(
        rejection.reason,
        Some(RefusalReason::UnknownId {
            kind: fm_command::IdKind::Scene,
            id: 99,
        })
    );

    // Input 3 shows scene 1, so locking it covers edits to that scene only.
    let locked = execute(
        &mut engine,
        "lock-input",
        EngineCommand::SetEditLock {
            scope: EditLockScope::Input(input(3)),
            locked: true,
        },
    );
    assert!(locked.receipt.accepted().is_some());
    let refused = execute(&mut engine, "locked", set(1, SceneFlattenMode::Precompose));
    assert_eq!(
        EditRejectionKind::of(
            &refused
                .receipt
                .rejected()
                .expect("locked scene edit refused")
                .rejection
        ),
        Some(EditRejectionKind::InputLocked)
    );
    assert_eq!(
        engine.show().scene(scene_id(1)).unwrap().flatten,
        SceneFlattenMode::Auto
    );
    let spare = execute(&mut engine, "spare", set(2, SceneFlattenMode::Precompose));
    assert!(spare.receipt.accepted().is_some());
    assert_eq!(
        engine.show().scene(scene_id(2)).unwrap().flatten,
        SceneFlattenMode::Precompose
    );

    let unlocked = execute(
        &mut engine,
        "unlock-input",
        EngineCommand::SetEditLock {
            scope: EditLockScope::Input(input(3)),
            locked: false,
        },
    );
    assert!(unlocked.receipt.accepted().is_some());
    let project = execute(
        &mut engine,
        "lock-project",
        EngineCommand::SetEditLock {
            scope: EditLockScope::Project,
            locked: true,
        },
    );
    assert!(project.receipt.accepted().is_some());
    let refused = execute(
        &mut engine,
        "project-locked",
        set(1, SceneFlattenMode::Precompose),
    );
    assert_eq!(
        EditRejectionKind::of(
            &refused
                .receipt
                .rejected()
                .expect("project-locked scene edit refused")
                .rejection
        ),
        Some(EditRejectionKind::ProjectLocked)
    );
}
