//! SW-018, Protocol 2.197: the live scene flatten-mode edit is an
//! `EditProject` command with a durable event, snapshot layout update, and
//! exact undo/redo through control.

use core::num::NonZeroU128;

use fm_auth::{CommandClass, Policy, Principal, Role, SessionId, UserId};
use fm_clock::ClockDomainId;
use fm_control::{ControlLimits, ControlService};
use fm_engine::{Engine, ShowState};
use fm_model::{Rgba8, Scene, SceneAnimation};
use fm_protocol::{
    CommandMessage, CommandPayload, CommandResult, EventPayload, RefusalReason, SceneFlattenMode,
    WireSceneId, encode_line,
};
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

fn wire_scene(value: u128) -> WireSceneId {
    WireSceneId::new(nonzero(value))
}

fn principal(role: Role) -> Principal {
    Principal::authenticated(
        UserId::new("user").unwrap(),
        SessionId::new("session").unwrap(),
        [role],
    )
}

fn service() -> ControlService {
    let mut show = ShowState::new(
        "show",
        vec![(input(1), "Camera".into()), (input(2), "Guest".into())],
        input(1),
        input(2),
    )
    .unwrap();
    show.set_scene(
        Scene {
            id: scene_id(40),
            name: "Two up".into(),
            background: Rgba8::OPAQUE_BLACK,
            layers: Vec::new(),
            animation: SceneAnimation::default(),
        },
        1_920,
        1_080,
    );
    let engine = Engine::new(
        show,
        FrameRate::new(60, 1).unwrap(),
        ClockDomainId::new(nonzero(1)),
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
#[allow(clippy::too_many_lines)]
fn scene_flatten_is_an_edit_project_command_with_layout_state_and_undo() {
    let mut control = service();
    assert_eq!(
        control.scene_layout_states()[0].layout.flatten,
        SceneFlattenMode::Auto
    );
    let payload = CommandPayload::SetSceneFlatten {
        scene: wire_scene(40),
        flatten: SceneFlattenMode::Precompose,
    };
    assert_eq!(
        control.required_classes(&payload).primary(),
        CommandClass::EditProject
    );

    let denied = control
        .submit(
            &principal(Role::Viewer),
            command(
                "scene-flatten-denied",
                "scene-flatten-denied-key",
                payload.clone(),
            ),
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

    let accepted = control
        .submit(
            &principal(Role::Graphics),
            command("scene-flatten", "scene-flatten-key", payload.clone()),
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
        EventPayload::SceneFlattenChanged {
            scene: wire_scene(40),
            flatten: SceneFlattenMode::Precompose,
        }
    );
    // Every emitted wire message round-trips through the codec.
    for message in accepted.output.clone().into_wire_messages() {
        let line = encode_line(&message).unwrap();
        assert_eq!(fm_protocol::decode_line(&line).unwrap(), message);
    }
    assert_eq!(
        control.scene_layout_states()[0].layout.flatten,
        SceneFlattenMode::Precompose
    );

    let undone = control
        .submit(
            &principal(Role::Graphics),
            command(
                "scene-flatten-undo",
                "scene-flatten-undo-key",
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
        EventPayload::SceneFlattenChanged {
            scene: wire_scene(40),
            flatten: SceneFlattenMode::Auto,
        }
    );
    assert_eq!(
        control.scene_layout_states()[0].layout.flatten,
        SceneFlattenMode::Auto
    );

    let redone = control
        .submit(
            &principal(Role::Graphics),
            command(
                "scene-flatten-redo",
                "scene-flatten-redo-key",
                CommandPayload::Redo {
                    expected_edit: None,
                },
            ),
            0,
        )
        .unwrap();
    assert!(matches!(
        redone.output.result,
        CommandResult::Accepted { .. }
    ));
    assert_eq!(
        redone.output.events[0].payload,
        EventPayload::SceneFlattenChanged {
            scene: wire_scene(40),
            flatten: SceneFlattenMode::Precompose,
        }
    );
    assert_eq!(
        control.scene_layout_states()[0].layout.flatten,
        SceneFlattenMode::Precompose
    );
}

#[test]
fn scene_flatten_refuses_an_unknown_scene_as_not_found() {
    let mut control = service();
    let refused = control
        .submit(
            &principal(Role::Graphics),
            command(
                "scene-flatten-unknown",
                "scene-flatten-unknown-key",
                CommandPayload::SetSceneFlatten {
                    scene: wire_scene(99),
                    flatten: SceneFlattenMode::Precompose,
                },
            ),
            0,
        )
        .unwrap();
    assert!(matches!(
        refused.output.result,
        CommandResult::Rejected { code, .. } if code == "not_found"
    ));
    assert!(refused.output.events.is_empty());
}
