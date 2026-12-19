//! SW-010: the persisted scope monitor session is a padlocked, undoable
//! project edit in the engine.

use core::num::NonZeroU128;

use fm_clock::ClockDomainId;
use fm_command::{CommandEnvelope, IdempotencyKey, RejectionCode};
use fm_engine::{
    Engine, EngineCommand, EngineCommandKind, EngineCommandOutcome, EngineEvent, ShowState,
};
use fm_types::{
    FrameRate, InputId, ScopeMonitorPoint, ScopeMonitorSettings, ScopeMonitorSplit,
    ScopeSplitOrientation,
};

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn engine() -> Engine {
    Engine::new(
        ShowState::new(
            "scopes",
            vec![(input(1), "Camera".into()), (input(2), "Guest".into())],
            input(1),
            input(2),
        )
        .unwrap(),
        FrameRate::new(25, 1).unwrap(),
        ClockDomainId::new(NonZeroU128::new(700).unwrap()),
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

fn session() -> ScopeMonitorSettings {
    ScopeMonitorSettings {
        point: ScopeMonitorPoint::Input(input(1)),
        scopes: [true, false, true, false],
        split: Some(ScopeMonitorSplit {
            orientation: ScopeSplitOrientation::Horizontal,
            video_basis_points: 6_000,
            scope_basis_points: 4_000,
        }),
        cadence_frames: 15,
    }
}

#[test]
fn scope_monitor_is_a_project_edit_with_undo_and_redo() {
    assert_eq!(
        EngineCommand::SetScopeMonitor {
            settings: session(),
        }
        .kind(),
        EngineCommandKind::ProjectEdit
    );
    let mut engine = engine();
    assert_eq!(
        engine.show().scope_monitor(),
        ScopeMonitorSettings::default()
    );
    let outcome = execute(
        &mut engine,
        "set",
        EngineCommand::SetScopeMonitor {
            settings: session(),
        },
    );
    assert!(
        outcome.receipt.accepted().is_some(),
        "{:?}",
        outcome.receipt
    );
    assert!(outcome.events.iter().any(|event| event.payload
        == EngineEvent::ScopeMonitorChanged {
            settings: session()
        }));
    assert_eq!(engine.show().scope_monitor(), session());

    let outcome = execute(
        &mut engine,
        "undo",
        EngineCommand::Undo {
            expected_edit: None,
        },
    );
    assert!(outcome.receipt.accepted().is_some());
    assert_eq!(
        engine.show().scope_monitor(),
        ScopeMonitorSettings::default()
    );
    let outcome = execute(
        &mut engine,
        "redo",
        EngineCommand::Redo {
            expected_edit: None,
        },
    );
    assert!(outcome.receipt.accepted().is_some());
    assert_eq!(engine.show().scope_monitor(), session());
}

#[test]
fn scope_monitor_refuses_an_unknown_input_point_and_invalid_bounds() {
    let mut engine = engine();
    let mut unknown = session();
    unknown.point = ScopeMonitorPoint::Input(input(99));
    let outcome = execute(
        &mut engine,
        "unknown",
        EngineCommand::SetScopeMonitor { settings: unknown },
    );
    let rejection = &outcome
        .receipt
        .rejected()
        .expect("an unknown monitoring point is refused")
        .rejection;
    assert_eq!(rejection.code, RejectionCode::NotFound);
    assert!(rejection.message.contains("input 99"));
    assert_eq!(
        engine.show().scope_monitor(),
        ScopeMonitorSettings::default()
    );

    let mut invalid = session();
    invalid.cadence_frames = 0;
    let outcome = execute(
        &mut engine,
        "cadence",
        EngineCommand::SetScopeMonitor { settings: invalid },
    );
    let rejection = &outcome
        .receipt
        .rejected()
        .expect("an invalid cadence is refused")
        .rejection;
    assert_eq!(rejection.code, RejectionCode::InvalidCommand);
    assert_eq!(
        engine.show().scope_monitor(),
        ScopeMonitorSettings::default()
    );

    let mut invalid = session();
    invalid.split = Some(ScopeMonitorSplit {
        orientation: ScopeSplitOrientation::Vertical,
        video_basis_points: 4_000,
        scope_basis_points: 5_000,
    });
    let outcome = execute(
        &mut engine,
        "split",
        EngineCommand::SetScopeMonitor { settings: invalid },
    );
    assert!(outcome.receipt.rejected().is_some());
    assert_eq!(
        engine.show().scope_monitor(),
        ScopeMonitorSettings::default()
    );
}
