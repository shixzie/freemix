//! SW-014: operator safe-area guides round-trip at Protocol 2.178.

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CommandMessage, CommandPayload, EditHistoryStatus, EngineIdentity,
    EventCursor, EventMessage, EventPayload, WireMessage, WireSafeAreaGuides, decode_line,
    encode_line,
};

fn round_trip(payload: CommandPayload) {
    let message = WireMessage::Command(CommandMessage {
        protocol: CURRENT_PROTOCOL_VERSION,
        id: "01K:test".to_owned(),
        idempotency_key: "operator-7:01K".to_owned(),
        expected_revision: Some(1_842),
        deadline_ms: Some(500),
        payload,
    });
    let line = encode_line(&message).unwrap();
    assert_eq!(decode_line(&line).unwrap(), message);
}

fn rich_selection() -> WireSafeAreaGuides {
    let mut guides = WireSafeAreaGuides::from_tokens(
        "action,title,4:3,16:9,9:16,rect:500:250:9000:7500,rect:0:0:100:100,outputs",
    )
    .unwrap();
    assert_eq!(guides.custom.len(), 2);
    guides.outputs = true;
    guides
}

#[test]
fn set_safe_area_guides_round_trips_every_switch() {
    round_trip(CommandPayload::SetSafeAreaGuides {
        guides: rich_selection(),
    });
    round_trip(CommandPayload::SetSafeAreaGuides {
        guides: WireSafeAreaGuides::NONE,
    });
}

#[test]
fn changed_event_round_trips_the_selection() {
    let guides = rich_selection();
    let message = WireMessage::Event(EventMessage {
        cursor: EventCursor {
            engine: EngineIdentity {
                engine_id: "engine".into(),
                state_epoch: 1,
                log_id: "log".into(),
            },
            revision: 2,
        },
        payload: EventPayload::SafeAreaGuidesChanged { guides },
        edit_history: EditHistoryStatus::EMPTY,
    });
    let line = encode_line(&message).unwrap();
    assert_eq!(decode_line(&line).unwrap(), message);
}

#[test]
fn the_wire_token_list_is_canonical_and_strict() {
    let all = rich_selection();
    assert_eq!(
        all.tokens(),
        "action,title,4:3,16:9,9:16,rect:500:250:9000:7500,rect:0:0:100:100,outputs"
    );
    assert_eq!(WireSafeAreaGuides::from_tokens(&all.tokens()), Some(all));
    assert_eq!(WireSafeAreaGuides::default().tokens(), "title");
    assert_eq!(WireSafeAreaGuides::NONE.tokens(), "-");
    let routed_only = WireSafeAreaGuides::from_tokens("outputs").unwrap();
    assert!(routed_only.is_empty() && routed_only.outputs);
    assert_eq!(routed_only.tokens(), "outputs");
    for invalid in [
        "",
        "title,title",
        "safe",
        "16:8",
        "outputs,outputs",
        "rect:1:2:3",
        "rect:0:0:0:1",
        "rect:5000:0:5001:1",
        "rect:1:1:1:1,rect:1:1:1:1",
        "-,title",
    ] {
        assert_eq!(WireSafeAreaGuides::from_tokens(invalid), None, "{invalid}");
    }
}
