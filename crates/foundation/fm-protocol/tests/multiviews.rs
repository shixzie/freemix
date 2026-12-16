//! SW-011: two independent multiview definitions and wire state round-trip at
//! Protocol 2.182.

use core::num::NonZeroU128;

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, MAX_WIRE_MULTIVIEWS, MultiviewOperation, MultiviewRequest,
    MultiviewResponse, ProtocolVersion, WireInputId, WireMessage, WireMultiviewConfidence,
    WireMultiviewDefinition, WireMultiviewOverlays, WireMultiviewSlot, WireMultiviewSource,
    decode_line, encode_line,
};

fn input(value: u128) -> WireInputId {
    WireInputId::new(NonZeroU128::new(value).unwrap())
}

fn definition(name: &str) -> WireMultiviewDefinition {
    WireMultiviewDefinition {
        name: name.into(),
        columns: 2,
        rows: 2,
        sources: vec![
            WireMultiviewSource::Program,
            WireMultiviewSource::Preview,
            WireMultiviewSource::Input(input(7)),
            WireMultiviewSource::Mix(2),
        ],
        confidence: WireMultiviewConfidence::SingleInput(input(7)),
        overlays: WireMultiviewOverlays {
            labels: true,
            tally: true,
            clocks: false,
            meters: true,
        },
    }
}

#[test]
fn multiview_requests_and_responses_round_trip() {
    assert_eq!(CURRENT_PROTOCOL_VERSION, ProtocolVersion::new(2, 182));
    assert_eq!(MAX_WIRE_MULTIVIEWS, 2);
    let requests = [
        MultiviewOperation::Status,
        MultiviewOperation::Clear { slot: 2 },
        MultiviewOperation::Set {
            slot: 1,
            definition: definition("Studio A"),
        },
    ];
    for operation in requests {
        let message = WireMessage::MultiviewRequest(MultiviewRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: "mv-1".into(),
            operation,
        });
        let line = encode_line(&message).unwrap();
        assert_eq!(decode_line(&line).unwrap(), message);
    }
    let response = WireMessage::MultiviewResponse(MultiviewResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "mv-1".into(),
        slots: vec![WireMultiviewSlot {
            slot: 1,
            definition: definition("Studio A"),
        }],
        error: None,
    });
    let line = encode_line(&response).unwrap();
    assert_eq!(decode_line(&line).unwrap(), response);
    assert!(line.starts_with("multiview_response\tprotocol=2.182\trequest_id=mv-1\t"));
    assert!(line.contains("multiviews="));
}

#[test]
fn malformed_multiview_records_are_refused() {
    let valid = encode_line(&WireMessage::MultiviewRequest(MultiviewRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "mv-1".into(),
        operation: MultiviewOperation::Set {
            slot: 1,
            definition: definition("Studio A"),
        },
    }))
    .unwrap();
    for bad in [
        valid.replace("slot=1", "slot=3"),
        valid.replace(
            "sources=program%2Cpreview%2Cinput%3A7%2Cmix%3A2",
            "sources=program%2Cprogram",
        ),
        valid.replace(
            "sources=program%2Cpreview%2Cinput%3A7%2Cmix%3A2",
            "sources=mix%3A0",
        ),
        valid.replace("confidence=single_input%3A7", "confidence=single_input%3A9"),
        valid.replace("overlays=11", "overlays=16"),
        valid.replace("columns=2", "columns=0"),
        valid.replace("columns=2", "columns=5"),
        format!("{valid}extra=1\n"),
    ] {
        assert_ne!(bad, valid);
        assert!(decode_line(&bad).is_err(), "{bad}");
    }
    let duplicate = "multiview_request\tprotocol=2.182\trequest_id=r\taction=status\textra=1\n";
    assert!(decode_line(duplicate).is_err());
    for response in [
        "multiview_response\tprotocol=2.182\trequest_id=r\tmultiviews=2~A~1~1~program~none~0;1~B~1~1~preview~none~0\n",
        "multiview_response\tprotocol=2.182\trequest_id=r\tmultiviews=1~A~1~1~program~none~0;1~B~1~1~preview~none~0\n",
        "multiview_response\tprotocol=2.182\trequest_id=r\tmultiviews=1~A~1~1~program~none~0\textra=1\n",
    ] {
        assert!(decode_line(response).is_err(), "{response}");
    }
}
