//! SW-010: the scope monitor session is an `EditProject` command with a
//! replicated snapshot field, durable event, and undo/redo in control.

use core::num::NonZeroU128;

use fm_auth::{CommandClass, Policy, Principal, Role, SessionId, UserId};
use fm_clock::ClockDomainId;
use fm_control::{ControlLimits, ControlService};
use fm_engine::{Engine, ShowState};
use fm_protocol::{
    CommandMessage, CommandPayload, CommandResult, EventPayload, RefusalReason,
    WireScopeMonitorSettings,
};
use fm_types::{FrameRate, InputId};

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn principal(role: Role) -> Principal {
    Principal::authenticated(
        UserId::new("user").unwrap(),
        SessionId::new("session").unwrap(),
        [role],
    )
}

fn service() -> ControlService {
    let show = ShowState::new(
        "show",
        vec![
            (input(1), "Camera".into()),
            (input(2), "Guest".into()),
            (input(3), "Media".into()),
        ],
        input(1),
        input(2),
    )
    .unwrap();
    let engine = Engine::new(
        show,
        FrameRate::new(60, 1).unwrap(),
        ClockDomainId::new(NonZeroU128::new(1).unwrap()),
    );
    ControlService::new(
        engine,
        Policy::production(),
        "engine-a",
        "log-a",
        ControlLimits {
            retained_events: 8,
            max_subscribers: 8,
            subscriber_queue: 8,
        },
    )
}

fn command(id: &str, key: &str, payload: CommandPayload) -> CommandMessage {
    CommandMessage {
        protocol: fm_protocol::CURRENT_PROTOCOL_VERSION,
        id: id.to_owned(),
        idempotency_key: key.to_owned(),
        expected_revision: None,
        deadline_ms: None,
        payload,
    }
}

#[test]
fn scope_monitor_is_an_edit_project_command_with_snapshot_event_and_undo() {
    let mut control = service();
    assert_eq!(
        control.snapshot().snapshot.scope_monitor,
        WireScopeMonitorSettings::default()
    );
    let settings = WireScopeMonitorSettings::from_tokens(
        "input:1;waveform,vectorscope;horizontal:6000:4000;15",
    )
    .unwrap();
    let payload = CommandPayload::SetScopeMonitor { settings };
    assert_eq!(
        control.required_classes(&payload).primary(),
        CommandClass::EditProject
    );
    let accepted = control
        .submit(
            &principal(Role::Admin),
            command("scope", "scope-key", payload.clone()),
            0,
        )
        .unwrap();
    assert!(
        matches!(accepted.output.result, CommandResult::Accepted { .. }),
        "{:?}",
        accepted.output.result
    );
    assert_eq!(accepted.output.events.len(), 1);
    assert_eq!(
        accepted.output.events[0].payload,
        EventPayload::ScopeMonitorChanged { settings }
    );
    assert_eq!(control.snapshot().snapshot.scope_monitor, settings);

    let denied = control
        .submit(
            &principal(Role::Viewer),
            command("scope-denied", "scope-denied-key", payload),
            0,
        )
        .unwrap();
    assert!(matches!(
        denied.output.result,
        CommandResult::Rejected {
            code,
            reason: Some(RefusalReason::PermissionDenied),
            ..
        } if code == "permission_denied"
    ));

    let undone = control
        .submit(
            &principal(Role::Admin),
            command(
                "scope-undo",
                "scope-undo-key",
                CommandPayload::Undo {
                    expected_edit: None,
                },
            ),
            0,
        )
        .unwrap();
    assert!(matches!(
        undone.output.result,
        CommandResult::Accepted { .. }
    ));
    assert_eq!(
        undone.output.events[0].payload,
        EventPayload::ScopeMonitorChanged {
            settings: WireScopeMonitorSettings::default()
        }
    );
    assert_eq!(
        control.snapshot().snapshot.scope_monitor,
        WireScopeMonitorSettings::default()
    );
}
