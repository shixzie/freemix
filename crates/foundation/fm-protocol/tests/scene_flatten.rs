//! SW-018, Protocol 2.197: the live scene flatten-mode edit
//! (`scene_flatten_set`) and `scene_flatten_changed` event carry the exact
//! `auto|precompose` token and refuse malformed or unknown values.

use core::num::NonZeroU128;

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CodecError, CommandMessage, CommandPayload, EditHistoryStatus,
    EngineIdentity, EventCursor, EventMessage, EventPayload, ProtocolVersion, SceneFlattenMode,
    WireMessage, WireSceneId, decode_line, encode_line,
};

const PREFIX: &str = "command\tprotocol=2.197\tid=a\tidempotency_key=k";

fn scene(value: u128) -> WireSceneId {
    WireSceneId::new(NonZeroU128::new(value).unwrap())
}

fn command(flatten: SceneFlattenMode) -> WireMessage {
    WireMessage::Command(CommandMessage {
        protocol: CURRENT_PROTOCOL_VERSION,
        id: "a".to_owned(),
        idempotency_key: "k".to_owned(),
        expected_revision: Some(11),
        deadline_ms: None,
        payload: CommandPayload::SetSceneFlatten {
            scene: scene(3),
            flatten,
        },
    })
}

fn event(flatten: SceneFlattenMode) -> WireMessage {
    WireMessage::Event(EventMessage {
        cursor: EventCursor {
            engine: EngineIdentity {
                engine_id: "engine".into(),
                state_epoch: 1,
                log_id: "log".into(),
            },
            revision: 2,
        },
        payload: EventPayload::SceneFlattenChanged {
            scene: scene(3),
            flatten,
        },
        edit_history: EditHistoryStatus::EMPTY,
    })
}

#[test]
fn protocol_is_2_197() {
    assert_eq!(CURRENT_PROTOCOL_VERSION, ProtocolVersion::new(2, 197));
}

#[test]
fn scene_flatten_set_and_changed_round_trip_exactly() {
    let line = encode_line(&command(SceneFlattenMode::Precompose)).unwrap();
    assert_eq!(
        line,
        format!(
            "{PREFIX}\texpected_revision=11\tpayload=scene_flatten_set\tscene=3\tflatten=precompose\n"
        )
    );
    assert_eq!(
        decode_line(&line).unwrap(),
        command(SceneFlattenMode::Precompose)
    );
    let line = encode_line(&command(SceneFlattenMode::Auto)).unwrap();
    assert_eq!(
        line,
        format!(
            "{PREFIX}\texpected_revision=11\tpayload=scene_flatten_set\tscene=3\tflatten=auto\n"
        )
    );
    assert_eq!(decode_line(&line).unwrap(), command(SceneFlattenMode::Auto));

    for flatten in [SceneFlattenMode::Auto, SceneFlattenMode::Precompose] {
        let line = encode_line(&event(flatten)).unwrap();
        assert!(
            line.contains(&format!(
                "event=scene_flatten_changed\tscene=3\tflatten={}",
                flatten.token()
            )),
            "{line}"
        );
        assert_eq!(decode_line(&line).unwrap(), event(flatten));
    }
}

#[test]
fn malformed_scene_flatten_fields_are_refused_on_commands_and_events() {
    let command = encode_line(&command(SceneFlattenMode::Auto)).unwrap();
    for malformed in [
        command.replace("flatten=auto", "flatten=pre-compose"),
        command.replace("flatten=auto", "flatten="),
        command.replace("\tflatten=auto", ""),
        command.replace("scene=3", "scene=0"),
        command.replace("scene=3", "scene=03"),
    ] {
        assert_ne!(malformed, command);
        assert!(
            matches!(
                decode_line(&malformed),
                Err(CodecError::InvalidField { .. } | CodecError::MissingField(_))
            ),
            "{malformed}"
        );
    }
    let event = encode_line(&event(SceneFlattenMode::Precompose)).unwrap();
    for malformed in [
        event.replace("flatten=precompose", "flatten=maybe"),
        event.replace("\tflatten=precompose", ""),
        event.replace("scene=3", "scene=0"),
    ] {
        assert_ne!(malformed, event);
        assert!(
            matches!(
                decode_line(&malformed),
                Err(CodecError::InvalidField { .. } | CodecError::MissingField(_))
            ),
            "{malformed}"
        );
    }
}
