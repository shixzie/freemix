//! SW-011: two independent multiview definitions and wire state round-trip at
//! Protocol 2.182.

use core::num::NonZeroU128;

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, MAX_WIRE_MULTIVIEWS, MultiviewFrameAssembler, MultiviewFrameMessage,
    MultiviewFrameRequest, MultiviewOperation, MultiviewRequest, MultiviewResponse,
    ProtocolVersion, ServerIdentity, WireInputId, WireMessage, WireMultiviewConfidence,
    WireMultiviewDefinition, WireMultiviewOverlays, WireMultiviewSlot, WireMultiviewSource,
    decode_line, encode_line, encode_qoi_rgb, multiview_frame_parts,
};

fn input(value: u128) -> WireInputId {
    WireInputId::new(NonZeroU128::new(value).unwrap())
}

fn server() -> ServerIdentity {
    ServerIdentity {
        engine_id: "engine-a".into(),
        project_id: "project-9".into(),
        state_epoch: 1,
        log_id: "log-a".into(),
    }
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
    assert_eq!(CURRENT_PROTOCOL_VERSION, ProtocolVersion::new(2, 184));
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
    assert!(line.starts_with("multiview_response\tprotocol=2.184\trequest_id=mv-1\t"));
    assert!(line.contains("multiviews="));
}

#[test]
fn multiview_frame_requests_and_parts_round_trip() {
    let request = WireMessage::MultiviewFrameRequest(MultiviewFrameRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "mv-frame-1".into(),
        slot: 2,
        width: 160,
        height: 90,
    });
    let line = encode_line(&request).unwrap();
    assert!(
        line.starts_with(
            "multiview_frame_request\tprotocol=2.184\trequest_id=mv-frame-1\tslot=2\t"
        ),
        "{line}"
    );
    assert_eq!(decode_line(&line).unwrap(), request);

    let qoi = encode_qoi_rgb(2, 1, &[255, 0, 0, 0, 255, 0], 6, 3).unwrap();
    let parts = multiview_frame_parts(&server(), "mv-frame-1", 1, 42, 2, 1, &qoi);
    assert_eq!(parts.len(), 1);
    let mut assembler = MultiviewFrameAssembler::new();
    let mut decoded = None;
    for part in &parts {
        let line = encode_line(&WireMessage::MultiviewFrame(part.clone())).unwrap();
        assert!(line.starts_with("multiview_frame\tengine_id=engine-a\t"));
        let WireMessage::MultiviewFrame(decoded_part) = decode_line(&line).unwrap() else {
            panic!("expected multiview_frame");
        };
        assert_eq!(&decoded_part, part);
        if let Some(image) = assembler.push(&decoded_part).unwrap() {
            decoded = Some(image);
        }
    }
    let image = decoded.expect("the frame completed");
    assert_eq!(
        (image.request_id.as_str(), image.slot, image.frame),
        ("mv-frame-1", 1, 42)
    );
    assert_eq!(image.rgba.as_ref(), &[255, 0, 0, 255, 0, 255, 0, 255]);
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
    let duplicate = "multiview_request\tprotocol=2.184\trequest_id=r\taction=status\textra=1\n";
    assert!(decode_line(duplicate).is_err());
    for response in [
        "multiview_response\tprotocol=2.184\trequest_id=r\tmultiviews=2~A~1~1~program~none~0;1~B~1~1~preview~none~0\n",
        "multiview_response\tprotocol=2.184\trequest_id=r\tmultiviews=1~A~1~1~program~none~0;1~B~1~1~preview~none~0\n",
        "multiview_response\tprotocol=2.184\trequest_id=r\tmultiviews=1~A~1~1~program~none~0\textra=1\n",
    ] {
        assert!(decode_line(response).is_err(), "{response}");
    }
    let qoi = encode_qoi_rgb(2, 1, &[255, 0, 0, 0, 255, 0], 6, 3).unwrap();
    let part = &multiview_frame_parts(&server(), "r", 1, 7, 2, 1, &qoi)[0];
    let valid_frame = encode_line(&WireMessage::MultiviewFrame(part.clone())).unwrap();
    for bad in [
        valid_frame.replace("slot=1", "slot=3"),
        valid_frame.replace("width=2", "width=0"),
        valid_frame.replace("height=1", "height=361"),
        valid_frame.replace("part=0", "part=1"),
        valid_frame.replace("parts=1", "parts=0"),
        format!("{valid_frame}extra=1\n"),
    ] {
        assert_ne!(bad, valid_frame);
        assert!(decode_line(&bad).is_err(), "{bad}");
    }
    let mut assembler = MultiviewFrameAssembler::new();
    assert_eq!(
        assembler.push(&MultiviewFrameMessage {
            parts: 2,
            ..part.clone()
        }),
        Ok(None)
    );
    assert!(
        assembler
            .push(&MultiviewFrameMessage {
                part: 0,
                ..part.clone()
            })
            .is_err()
    );
}
