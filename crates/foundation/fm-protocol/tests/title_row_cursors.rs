//! GX-005: title row-cursor requests and wire state round-trip at
//! Protocol 2.183.

use core::num::NonZeroU128;

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, ProtocolVersion, TitleAirRequirement, TitlePreviewPolicy,
    TitleRowCursorEdge, TitleRowCursorNavigation, TitleRowCursorOperation, TitleRowCursorRequest,
    TitleRowCursorResponse, TitleRowValue, WireInputId, WireMessage, decode_line,
    decode_title_cursor_rows, encode_line, encode_title_cursor_rows,
};

fn input(value: u128) -> WireInputId {
    WireInputId::new(NonZeroU128::new(value).unwrap())
}

fn row(name: &str, score: &str) -> Vec<TitleRowValue> {
    vec![
        TitleRowValue {
            field: "Name".into(),
            value: name.into(),
        },
        TitleRowValue {
            field: "Score".into(),
            value: score.into(),
        },
    ]
}

fn request(operation: TitleRowCursorOperation) -> WireMessage {
    WireMessage::TitleRowCursorRequest(TitleRowCursorRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "cursor-1".into(),
        input: input(9),
        operation,
    })
}

#[test]
fn title_row_cursor_requests_round_trip() {
    assert_eq!(CURRENT_PROTOCOL_VERSION, ProtocolVersion::new(2, 184));
    let operations = [
        TitleRowCursorOperation::Load {
            rows: vec![row("Ada", "1"), row("Bo", "2")],
            edge: TitleRowCursorEdge::Wrap,
        },
        TitleRowCursorOperation::Navigate {
            navigation: TitleRowCursorNavigation::First,
        },
        TitleRowCursorOperation::Navigate {
            navigation: TitleRowCursorNavigation::Last,
        },
        TitleRowCursorOperation::Navigate {
            navigation: TitleRowCursorNavigation::Next,
        },
        TitleRowCursorOperation::Navigate {
            navigation: TitleRowCursorNavigation::Previous,
        },
        TitleRowCursorOperation::Navigate {
            navigation: TitleRowCursorNavigation::Index { index: 1 },
        },
        TitleRowCursorOperation::SelectWhere {
            key: "Name".into(),
            value: "Bo".into(),
        },
        TitleRowCursorOperation::Clear,
        TitleRowCursorOperation::Stage {
            policy: TitlePreviewPolicy::KeepLiveOnError,
        },
        TitleRowCursorOperation::Bind {
            base_revision: 4,
            require: TitleAirRequirement::OffAir,
            keep_live: true,
        },
        TitleRowCursorOperation::Status,
    ];
    for operation in operations {
        let message = request(operation);
        let line = encode_line(&message).unwrap();
        assert!(line.starts_with("title_row_cursor_request\t"), "{line}");
        assert_eq!(decode_line(&line).unwrap(), message);
    }
}

#[test]
fn title_cursor_row_lists_round_trip_and_reject_non_rows() {
    let rows = vec![row("Ada", "1"), row("Bo,=;%", "2\n3")];
    let encoded = encode_title_cursor_rows(&rows).unwrap();
    assert_eq!(decode_title_cursor_rows(&encoded).unwrap(), rows);
    assert!(decode_title_cursor_rows("!!!").is_err());
    assert!(decode_title_cursor_rows("").unwrap().is_empty());
    assert!(encode_title_cursor_rows(&[Vec::new()]).is_err());
}

#[test]
fn title_row_cursor_responses_round_trip() {
    let loaded = WireMessage::TitleRowCursorResponse(TitleRowCursorResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "cursor-1".into(),
        input: input(9),
        loaded: true,
        edge: TitleRowCursorEdge::Wrap,
        rows: 2,
        selected: Some(1),
        row: row("Bo", "2"),
        error: None,
    });
    let line = encode_line(&loaded).unwrap();
    assert!(
        line.starts_with("title_row_cursor_response\tprotocol=2.184\trequest_id=cursor-1\t"),
        "{line}"
    );
    assert_eq!(decode_line(&line).unwrap(), loaded);

    let empty = WireMessage::TitleRowCursorResponse(TitleRowCursorResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "cursor-2".into(),
        input: input(9),
        loaded: false,
        edge: TitleRowCursorEdge::Stop,
        rows: 0,
        selected: None,
        row: Vec::new(),
        error: Some("no rows are loaded for this title".into()),
    });
    let line = encode_line(&empty).unwrap();
    assert!(!line.contains("selected="), "{line}");
    assert_eq!(decode_line(&line).unwrap(), empty);

    let refused = WireMessage::TitleRowCursorResponse(TitleRowCursorResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "cursor-3".into(),
        input: input(9),
        loaded: true,
        edge: TitleRowCursorEdge::Stop,
        rows: 2,
        selected: Some(0),
        row: row("Ada", "1"),
        error: Some("_task failed".into()),
    });
    let line = encode_line(&refused).unwrap();
    assert_eq!(decode_line(&line).unwrap(), refused);
}

#[test]
fn malformed_title_row_cursor_records_are_refused() {
    let base_load = "title_row_cursor_request\tprotocol=2.184\trequest_id=r\tinput=9\taction=load";
    for line in [
        format!("{base_load}\tedge=nope\trows=\n"),
        format!("{base_load}\tedge=stop\trows=!!!\n"),
        format!("{base_load}\tedge=stop\trows=invalid\n"),
        format!("{base_load}\tedge=stop\n"),
        "title_row_cursor_request\tprotocol=2.184\trequest_id=r\tinput=9\taction=navigate\tnavigation=sideways\n".into(),
        "title_row_cursor_request\tprotocol=2.184\trequest_id=r\tinput=9\taction=navigate\tnavigation=index\n".into(),
        "title_row_cursor_request\tprotocol=2.184\trequest_id=r\tinput=9\taction=navigate\tnavigation=index\tindex=01\n".into(),
        "title_row_cursor_request\tprotocol=2.184\trequest_id=r\tinput=9\taction=select_where\tkey=\tvalue=x\n".into(),
        "title_row_cursor_request\tprotocol=2.184\trequest_id=r\tinput=9\taction=stage\tpolicy=nope\n".into(),
        "title_row_cursor_request\tprotocol=2.184\trequest_id=r\tinput=9\taction=bind\tbase_revision=01\trequire=off_air\tkeep_live=0\n".into(),
        "title_row_cursor_request\tprotocol=2.184\trequest_id=r\tinput=9\taction=bind\tbase_revision=1\trequire=maybe\tkeep_live=0\n".into(),
        "title_row_cursor_request\tprotocol=2.184\trequest_id=r\tinput=9\taction=status\textra=1\n".into(),
    ] {
        assert!(decode_line(&line).is_err(), "{line:?}");
    }

    // Empty rows cannot round-trip as a row.
    let empty_row = request(TitleRowCursorOperation::Load {
        rows: vec![Vec::new()],
        edge: TitleRowCursorEdge::Stop,
    });
    assert!(encode_line(&empty_row).is_err());
    let too_many = request(TitleRowCursorOperation::Load {
        rows: vec![row("Ada", "1"); fm_protocol::MAX_TITLE_ROW_CURSOR_ROWS + 1],
        edge: TitleRowCursorEdge::Stop,
    });
    assert!(encode_line(&too_many).is_err());

    let base = "title_row_cursor_response\tprotocol=2.184\trequest_id=r\tinput=9\tedge=stop";
    for line in [
        format!("{base}\tloaded=0\trows=1\trow=\n"),
        format!("{base}\tloaded=1\trows=2\tselected=2\trow=QQ5zY29yZQ\n"),
        format!("{base}\tloaded=1\trows=2\tselected=0\trow=\n"),
        format!("{base}\tloaded=1\trows=2\tselected=00\trow=QQ5zY29yZQ\n"),
        format!("{base}\tloaded=1\trows=2\trow=QQ5zY29yZQ\n"),
        "title_row_cursor_response\tprotocol=2.184\trequest_id=r\tinput=9\tloaded=0\tedge=wrap\trows=0\trow=\n".into(),
    ] {
        assert!(decode_line(&line).is_err(), "{line:?}");
    }
}
