//! GX-005: title data-binding preview commands and state round-trip
//! (introduced at Protocol 2.175).

use core::num::NonZeroU128;

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CommandMessage, CommandPayload, TitleAirRequirement,
    TitlePreviewBoundValue, TitlePreviewChange, TitlePreviewOperation, TitlePreviewPolicy,
    TitlePreviewStaged, TitlePreviewStateRequest, TitlePreviewStateResponse, TitlePreviewValue,
    TitleRowValue, WireInputId, WireMessage, decode_line, encode_line,
};

fn input(value: u128) -> WireInputId {
    WireInputId::new(NonZeroU128::new(value).unwrap())
}

fn message(operation: TitlePreviewOperation) -> WireMessage {
    WireMessage::Command(CommandMessage {
        protocol: CURRENT_PROTOCOL_VERSION,
        id: "01K:preview".to_owned(),
        idempotency_key: "operator-7:01K-preview".to_owned(),
        expected_revision: Some(9),
        deadline_ms: Some(500),
        payload: CommandPayload::TitlePreview {
            input: input(7),
            operation,
        },
    })
}

#[test]
fn title_preview_operations_round_trip() {
    let operations = [
        TitlePreviewOperation::Stage {
            policy: TitlePreviewPolicy::KeepLiveOnError,
            values: vec![
                TitleRowValue {
                    field: "Name".to_owned(),
                    value: "Harbor City".to_owned(),
                },
                TitleRowValue {
                    field: "Score".to_owned(),
                    value: "12".to_owned(),
                },
            ],
        },
        TitlePreviewOperation::Commit {
            base_revision: 4,
            require: TitleAirRequirement::OnAir,
        },
        TitlePreviewOperation::Discard,
    ];
    for operation in operations {
        let message = message(operation);
        let line = encode_line(&message).unwrap();
        assert!(line.contains("payload=title_preview"), "{line}");
        assert_eq!(decode_line(&line).unwrap(), message);
    }
    let stage = encode_line(&message(TitlePreviewOperation::Stage {
        policy: TitlePreviewPolicy::RequireComplete,
        values: vec![],
    }))
    .unwrap();
    assert!(stage.contains("action=stage"), "{stage}");
    assert!(stage.contains("policy=require_complete"), "{stage}");
    let discard = encode_line(&message(TitlePreviewOperation::Discard)).unwrap();
    assert!(discard.contains("action=discard"), "{discard}");
}

#[test]
fn malformed_preview_commands_are_refused() {
    for line in [
        "command\tprotocol=2.176\tid=a\tidempotency_key=k\tpayload=title_preview\tinput=7\taction=stage\tpolicy=nope\tvalues=\n",
        "command\tprotocol=2.176\tid=a\tidempotency_key=k\tpayload=title_preview\tinput=7\taction=stage\tpolicy=require_complete\tvalues=ZmllbGQ6dmFsdWU\n",
        "command\tprotocol=2.176\tid=a\tidempotency_key=k\tpayload=title_preview\tinput=7\taction=commit\tbase_revision=01\trequire=on_air\n",
        "command\tprotocol=2.176\tid=a\tidempotency_key=k\tpayload=title_preview\tinput=7\taction=commit\tbase_revision=1\trequire=maybe\n",
        "command\tprotocol=2.176\tid=a\tidempotency_key=k\tpayload=title_preview\tinput=7\taction=unknown\n",
    ] {
        assert!(decode_line(line).is_err(), "{line:?}");
    }
}

#[test]
fn title_preview_state_requests_and_responses_round_trip() {
    let request = WireMessage::TitlePreviewStateRequest(TitlePreviewStateRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "preview-state-1".into(),
        input: input(7),
    });
    let line = encode_line(&request).unwrap();
    assert_eq!(decode_line(&line).unwrap(), request);

    let response = WireMessage::TitlePreviewStateResponse(TitlePreviewStateResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "preview-state-1".into(),
        input: input(7),
        policy: TitlePreviewPolicy::KeepLiveOnError,
        preview_revision: 3,
        title_field_revision: 5,
        on_air: true,
        live: vec![
            TitlePreviewValue {
                field: "Bar color".into(),
                value: TitlePreviewBoundValue::Color {
                    red: 0x11,
                    green: 0x22,
                    blue: 0x33,
                    alpha: 0xff,
                },
            },
            TitlePreviewValue {
                field: "Logo".into(),
                value: TitlePreviewBoundValue::Image("asset://logo.png".into()),
            },
            TitlePreviewValue {
                field: "Score".into(),
                value: TitlePreviewBoundValue::Number(12),
            },
            TitlePreviewValue {
                field: "Shown".into(),
                value: TitlePreviewBoundValue::Visible(true),
            },
            TitlePreviewValue {
                field: "Title".into(),
                value: TitlePreviewBoundValue::Text("Harbor City".into()),
            },
        ],
        staged: Some(TitlePreviewStaged {
            base_revision: 3,
            changes: vec![
                TitlePreviewChange::Added {
                    field: "Added".into(),
                    value: TitlePreviewBoundValue::Text("new".into()),
                },
                TitlePreviewChange::Changed {
                    field: "Score".into(),
                    previous: TitlePreviewBoundValue::Number(12),
                    value: TitlePreviewBoundValue::Number(13),
                },
                TitlePreviewChange::Removed {
                    field: "Title".into(),
                    previous: TitlePreviewBoundValue::Text("Harbor City".into()),
                },
            ],
        }),
    });
    let line = encode_line(&response).unwrap();
    assert!(
        line.starts_with("title_preview_state_response\tprotocol="),
        "{line}"
    );
    assert_eq!(decode_line(&line).unwrap(), response);

    let no_stage = WireMessage::TitlePreviewStateResponse(TitlePreviewStateResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "preview-state-2".into(),
        input: input(7),
        policy: TitlePreviewPolicy::RequireComplete,
        preview_revision: 0,
        title_field_revision: 0,
        on_air: false,
        live: vec![],
        staged: None,
    });
    let line = encode_line(&no_stage).unwrap();
    assert!(!line.contains("staged_"), "{line}");
    assert_eq!(decode_line(&line).unwrap(), no_stage);
}

#[test]
fn malformed_preview_state_responses_are_refused() {
    let base = "title_preview_state_response\tprotocol=2.176\trequest_id=r\tinput=7\tpolicy=require_complete\tpreview_revision=0\ttitle_field_revision=0\ton_air=0\tpreview_live=";
    for suffix in [
        "c1122334", // color missing alpha
        "v2",
        "QQ.zbad",      // unknown value kind
        "QQ.t,QQ.t",    // duplicate field
        "QQ.n01",       // non-canonical number
        "Alice.t,QQ.t", // not ascending by field name
    ] {
        let line = format!("{base}{suffix}\n");
        assert!(decode_line(&line).is_err(), "{line:?}");
    }
    for line in [
        "title_preview_state_response\tprotocol=2.176\trequest_id=r\tinput=7\tpolicy=require_complete\tpreview_revision=0\ttitle_field_revision=0\ton_air=0\tpreview_live=\tstaged_base_revision=0\n",
        "title_preview_state_response\tprotocol=2.176\trequest_id=r\tinput=7\tpolicy=require_complete\tpreview_revision=0\ttitle_field_revision=0\ton_air=0\tpreview_live=\tstaged_base_revision=0\tstaged_changes=QQ.x.t.t\n",
        "title_preview_state_response\tprotocol=2.176\trequest_id=r\tinput=7\tpolicy=require_complete\tpreview_revision=0\ttitle_field_revision=0\ton_air=0\tpreview_live=\tstaged_base_revision=0\tstaged_changes=QQ.a.t.-\n",
        "title_preview_state_response\tprotocol=2.176\trequest_id=r\tinput=7\tpolicy=require_complete\tpreview_revision=0\ttitle_field_revision=0\ton_air=0\tpreview_live=\tstaged_base_revision=0\tstaged_changes=QQ.a.-.t,QQ.r.t.-\n",
    ] {
        assert!(decode_line(line).is_err(), "{line:?}");
    }
}
