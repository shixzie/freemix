//! GX-003: protocol scoreboard commands and state round-trip at Protocol
//! 2.181.

use core::num::NonZeroU128;

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CommandMessage, CommandPayload, RuntimeEventMessage,
    RuntimeLifecycleEvent, ScoreboardClockFormat, ScoreboardClockStatus, ScoreboardEntry,
    ScoreboardExpiredClock, ScoreboardOperation, ScoreboardPreset, ScoreboardState,
    ScoreboardStateRequest, ScoreboardStateResponse, ScoreboardTeamStatus, ServerIdentity,
    WireInputId, WireMessage, decode_line, encode_line,
};

fn input(value: u128) -> WireInputId {
    WireInputId::new(NonZeroU128::new(value).unwrap())
}

fn message(operation: ScoreboardOperation) -> WireMessage {
    WireMessage::Command(CommandMessage {
        protocol: CURRENT_PROTOCOL_VERSION,
        id: "01K:scoreboard".to_owned(),
        idempotency_key: "operator-7:01K-score".to_owned(),
        expected_revision: Some(11),
        deadline_ms: Some(500),
        payload: CommandPayload::Scoreboard {
            input: input(9),
            operation,
        },
    })
}

#[test]
fn scoreboard_operations_round_trip() {
    let init = message(ScoreboardOperation::Init {
        preset: ScoreboardPreset::Basketball,
        home_name: "Harbor City".into(),
        home_abbreviation: "HAR".into(),
        away_name: "Valley United".into(),
        away_abbreviation: "VAL".into(),
    });
    let line = encode_line(&init).unwrap();
    assert!(line.contains("payload=scoreboard"), "{line}");
    assert!(line.contains("action=init"), "{line}");
    assert!(line.contains("preset=basketball"), "{line}");
    assert_eq!(decode_line(&line).unwrap(), init);

    let action = message(ScoreboardOperation::Action {
        expected_revision: 4,
        entries: vec![
            ScoreboardEntry {
                key: "home.score".into(),
                value: "3".into(),
            },
            ScoreboardEntry {
                key: "clock.running".into(),
                value: "true".into(),
            },
        ],
    });
    let line = encode_line(&action).unwrap();
    assert!(line.contains("action=action"), "{line}");
    assert!(line.contains("scoreboard_revision=4"), "{line}");
    assert_eq!(decode_line(&line).unwrap(), action);
}

#[test]
fn malformed_scoreboard_commands_are_refused() {
    let prefix = "command\tprotocol=2.181\tid=a\tidempotency_key=k\tpayload=scoreboard\tinput=9\t";
    for suffix in [
        "action=init\tpreset=tennis\thome_name=A\thome_abbreviation=A\taway_name=B\taway_abbreviation=B\n",
        "action=action\tscoreboard_revision=1\tentries=!!!\n",
        "action=action\tscoreboard_revision=01\tentries=\n",
        "action=action\tscoreboard_revision=1\n",
        "action=unknown\n",
    ] {
        let line = format!("{prefix}{suffix}");
        assert!(decode_line(&line).is_err(), "{line:?}");
    }
}

#[test]
fn scoreboard_state_requests_and_responses_round_trip() {
    let request = WireMessage::ScoreboardStateRequest(ScoreboardStateRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "score-1".into(),
        input: input(9),
    });
    let line = encode_line(&request).unwrap();
    assert_eq!(decode_line(&line).unwrap(), request);

    let response = WireMessage::ScoreboardStateResponse(ScoreboardStateResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "score-1".into(),
        input: input(9),
        frame: 75,
        state: Some(ScoreboardState {
            revision: 2,
            home: ScoreboardTeamStatus {
                name: "Harbor City".into(),
                abbreviation: "HAR".into(),
                score: 3,
                player: Some("23 Jane Doe".into()),
                roster: vec!["23 Jane Doe".into(), "7 Ana".into()],
            },
            away: ScoreboardTeamStatus {
                name: "Valley United".into(),
                abbreviation: "VAL".into(),
                score: 12,
                player: None,
                roster: vec![],
            },
            period: 2,
            clock: ScoreboardClockStatus {
                value_ms: 89_000,
                display: "01:29".into(),
                running: true,
                format: ScoreboardClockFormat::MinutesSeconds,
            },
            shot_clock: Some(ScoreboardClockStatus {
                value_ms: 14_000,
                display: "14".into(),
                running: false,
                format: ScoreboardClockFormat::MinutesSecondsTenths,
            }),
        }),
    });
    let line = encode_line(&response).unwrap();
    assert!(
        line.starts_with("scoreboard_state_response\tprotocol="),
        "{line}"
    );
    assert_eq!(decode_line(&line).unwrap(), response);

    let absent = WireMessage::ScoreboardStateResponse(ScoreboardStateResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "score-2".into(),
        input: input(9),
        frame: 0,
        state: None,
    });
    let line = encode_line(&absent).unwrap();
    assert!(line.contains("present=0"), "{line}");
    assert_eq!(decode_line(&line).unwrap(), absent);
}

#[test]
fn malformed_scoreboard_state_responses_are_refused() {
    let base = "scoreboard_state_response\tprotocol=2.181\trequest_id=r\tinput=9\tframe=0\tpresent=1\trevision=1\thome_name=A\thome_abbreviation=A\thome_score=0\thome_roster=\taway_name=B\taway_abbreviation=B\taway_score=0\taway_roster=\tperiod=1\tclock_value_ms=1000\tclock_display=00:01\tclock_running=0\tclock_format=minutes_seconds";
    for suffix in [
        "\tshot_clock_value_ms=1000\n",
        "\tshot_clock_value_ms=1000\tshot_clock_running=1\n",
        "\tshot_clock_running=1\n",
        "\tshot_clock_value_ms=01\tshot_clock_display=1\tshot_clock_running=1\tshot_clock_format=minutes_seconds\n",
        "\tshot_clock_value_ms=1000\tshot_clock_display=1\tshot_clock_running=1\tshot_clock_format=bogus\n",
    ] {
        let line = format!("{base}{suffix}");
        assert!(decode_line(&line).is_err(), "{line:?}");
    }
    let bad_roster = base.replace("home_roster=", "home_roster=!!!");
    assert!(decode_line(&format!("{bad_roster}\n")).is_err());
}

#[test]
fn scoreboard_expiry_runtime_events_round_trip() {
    for (clock, token, frame) in [
        (ScoreboardExpiredClock::Game, "game", 51),
        (ScoreboardExpiredClock::Shot, "shot", 26),
    ] {
        let message = WireMessage::RuntimeEvent(RuntimeEventMessage {
            server: ServerIdentity {
                engine_id: "engine".into(),
                project_id: "project".into(),
                state_epoch: 1,
                log_id: "log".into(),
            },
            revision: 4,
            generation: 2,
            sequence: 3,
            event: RuntimeLifecycleEvent::ScoreboardExpired {
                input: input(9),
                clock,
                frame,
            },
        });
        let line = encode_line(&message).unwrap();
        assert!(line.contains("event=scoreboard_expired"), "{line}");
        assert!(line.contains(&format!("clock={token}")), "{line}");
        assert_eq!(decode_line(&line).unwrap(), message);
    }
    let malformed = "runtime_event\tserver=engine/project/1/log\trevision=4\tgeneration=2\tsequence=3\tevent=scoreboard_expired\tinput=9\tclock=period\tframe=1\n";
    assert!(decode_line(malformed).is_err());
}
