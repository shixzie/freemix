//! SW-010: the scope monitor session round-trips at Protocol 2.192, and its
//! canonical token form is strict on every wire field.

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CodecError, CommandMessage, CommandPayload, EditHistoryStatus,
    EngineIdentity, EventCursor, EventMessage, EventPayload, WireMessage, WireScopeMonitorSettings,
    decode_line, encode_line,
};

fn custom() -> WireScopeMonitorSettings {
    let settings = WireScopeMonitorSettings::from_tokens(
        "input:7;waveform,vectorscope;horizontal:6000:4000;15",
    )
    .unwrap();
    assert_eq!(
        settings.tokens(),
        "input:7;waveform,vectorscope;horizontal:6000:4000;15"
    );
    settings
}

fn command(settings: WireScopeMonitorSettings) -> WireMessage {
    WireMessage::Command(CommandMessage {
        protocol: CURRENT_PROTOCOL_VERSION,
        id: "a".to_owned(),
        idempotency_key: "k".to_owned(),
        expected_revision: Some(11),
        deadline_ms: Some(500),
        payload: CommandPayload::SetScopeMonitor { settings },
    })
}

#[test]
fn set_scope_monitor_round_trips_every_session_shape() {
    for message in [
        command(WireScopeMonitorSettings::default()),
        command(custom()),
        command(
            WireScopeMonitorSettings::from_tokens("preview;-;vertical:2500:7500;3600").unwrap(),
        ),
    ] {
        let line = encode_line(&message).unwrap();
        assert_eq!(decode_line(&line).unwrap(), message, "{line}");
    }
}

#[test]
fn scope_monitor_changed_round_trips_the_settings() {
    let settings = custom();
    let message = WireMessage::Event(EventMessage {
        cursor: EventCursor {
            engine: EngineIdentity {
                engine_id: "engine".into(),
                state_epoch: 1,
                log_id: "log".into(),
            },
            revision: 2,
        },
        payload: EventPayload::ScopeMonitorChanged { settings },
        edit_history: EditHistoryStatus::EMPTY,
    });
    let line = encode_line(&message).unwrap();
    assert!(line.contains(
        "\tevent=scope_monitor_changed\tsettings=input%3A7%3Bwaveform%2Cvectorscope%3Bhorizontal%3A6000%3A4000%3B15"
    ));
    assert_eq!(decode_line(&line).unwrap(), message);
}

#[test]
fn malformed_scope_monitor_tokens_are_rejected_on_commands_and_events() {
    let line = encode_line(&command(custom())).unwrap();
    let encoded = "settings=input%3A7%3Bwaveform%2Cvectorscope%3Bhorizontal%3A6000%3A4000%3B15";
    assert!(line.contains(encoded));
    for invalid in [
        "settings=program%3Bbogus%3B-%3B1",
        "settings=program%3Bwaveform%2Cwaveform%3B-%3B1",
        "settings=program%3Bwaveform%3Bhorizontal%3A9999%3A0%3B1",
        "settings=program%3Bwaveform%3B-%3B0",
        "settings=program%3Bwaveform%3B-%3B3601",
        "settings=program%3Bwaveform%3B-%3B01",
    ] {
        let malformed = line.replace(encoded, invalid);
        assert_ne!(malformed, line);
        assert!(
            matches!(
                decode_line(&malformed),
                Err(CodecError::InvalidField {
                    field: "settings",
                    ..
                })
            ),
            "{malformed}"
        );
    }

    let event = encode_line(&WireMessage::Event(EventMessage {
        cursor: EventCursor {
            engine: EngineIdentity {
                engine_id: "engine".into(),
                state_epoch: 1,
                log_id: "log".into(),
            },
            revision: 2,
        },
        payload: EventPayload::ScopeMonitorChanged {
            settings: WireScopeMonitorSettings::default(),
        },
        edit_history: EditHistoryStatus::EMPTY,
    }))
    .unwrap();
    let malformed = event.replace(
        "settings=program%3Bwaveform%2Cparade%2Cvectorscope%2Chistogram%3B-%3B1",
        "settings=program%3Bwaveform%3B-%3B0",
    );
    assert!(matches!(
        decode_line(&malformed),
        Err(CodecError::InvalidField {
            field: "settings",
            ..
        })
    ));
}
