//! SW-011: two independent multiview definitions, live output frames, and
//! click-to-Preview wire state round-trip at Protocol 2.187.

use core::num::NonZeroU128;

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, MAX_WIRE_MULTIVIEWS, MultiviewFrameAssembler, MultiviewFrameMessage,
    MultiviewFrameRequest, MultiviewOperation, MultiviewRequest, MultiviewResponse,
    ProtocolVersion, ServerIdentity, WireInputId, WireMessage, WireMultiviewConfidence,
    WireMultiviewConfidenceDisplay, WireMultiviewDefinition, WireMultiviewOverlays,
    WireMultiviewSlot, WireMultiviewSource, WireMultiviewView, decode_line, encode_line,
    encode_qoi_rgb, multiview_frame_parts,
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
        confidence_display: WireMultiviewConfidenceDisplay::Separate,
        overlays: WireMultiviewOverlays {
            labels: true,
            tally: true,
            clocks: false,
            meters: true,
        },
        audio_meters: vec![
            WireMultiviewSource::Program,
            WireMultiviewSource::Input(input(7)),
        ],
    }
}

#[test]
fn multiview_requests_and_responses_round_trip() {
    assert_eq!(CURRENT_PROTOCOL_VERSION, ProtocolVersion::new(2, 197));
    assert_eq!(MAX_WIRE_MULTIVIEWS, 2);
    let requests = [
        MultiviewOperation::Status,
        MultiviewOperation::Clear { slot: 2 },
        MultiviewOperation::Set {
            slot: 1,
            definition: definition("Studio A"),
        },
        MultiviewOperation::Preview {
            slot: 2,
            view: WireMultiviewView::Confidence,
            x: 12,
            y: 7,
            width: 160,
            height: 90,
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
        selected: None,
        error: None,
    });
    let line = encode_line(&response).unwrap();
    assert_eq!(decode_line(&line).unwrap(), response);
    assert!(line.starts_with("multiview_response\tprotocol=2.197\trequest_id=mv-1\t"));
    assert!(line.contains("multiviews="));

    let preview = WireMessage::MultiviewRequest(MultiviewRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "mv-preview".into(),
        operation: MultiviewOperation::Preview {
            slot: 1,
            view: WireMultiviewView::Multiview,
            x: 12,
            y: 7,
            width: 160,
            height: 90,
        },
    });
    let line = encode_line(&preview).unwrap();
    assert!(
        line.starts_with(
            "multiview_request\tprotocol=2.197\trequest_id=mv-preview\taction=preview\tslot=1\tview=multiview\tx=12\ty=7\twidth=160\theight=90\n"
        ),
        "{line}"
    );
    assert_eq!(decode_line(&line).unwrap(), preview);
    let answered = WireMessage::MultiviewResponse(MultiviewResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "mv-preview".into(),
        slots: Vec::new(),
        selected: Some(input(7)),
        error: None,
    });
    let line = encode_line(&answered).unwrap();
    assert!(line.contains("\tselected=7"), "{line}");
    assert_eq!(decode_line(&line).unwrap(), answered);
}

#[test]
fn multiview_frame_requests_and_parts_round_trip() {
    let request = WireMessage::MultiviewFrameRequest(MultiviewFrameRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "mv-frame-1".into(),
        slot: 2,
        view: WireMultiviewView::Confidence,
        width: 160,
        height: 90,
    });
    let line = encode_line(&request).unwrap();
    assert!(
        line.starts_with(
            "multiview_frame_request\tprotocol=2.197\trequest_id=mv-frame-1\tslot=2\tview=confidence\t"
        ),
        "{line}"
    );
    assert_eq!(decode_line(&line).unwrap(), request);

    let qoi = encode_qoi_rgb(2, 1, &[255, 0, 0, 0, 255, 0], 6, 3).unwrap();
    let parts = multiview_frame_parts(
        &server(),
        "mv-frame-1",
        1,
        WireMultiviewView::Confidence,
        42,
        2,
        1,
        &qoi,
    );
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
        (
            image.request_id.as_str(),
            image.slot,
            image.view,
            image.frame
        ),
        ("mv-frame-1", 1, WireMultiviewView::Confidence, 42)
    );
    assert_eq!(image.rgba.as_ref(), &[255, 0, 0, 255, 0, 255, 0, 255]);
}

#[test]
#[allow(clippy::too_many_lines)] // every malformed field and refusal in one contract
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
        valid.replace("confidence_display=separate", "confidence_display=bogus"),
        valid.replace(
            "audio_meters=program%2Cinput%3A7",
            "audio_meters=program%2Cinput%3A9",
        ),
        valid.replace(
            "audio_meters=program%2Cinput%3A7",
            "audio_meters=program%2Cprogram",
        ),
        valid.replace("audio_meters=program%2Cinput%3A7", "audio_meters=-"),
        valid.replace("overlays=11", "overlays=16"),
        valid.replace("columns=2", "columns=0"),
        valid.replace("columns=2", "columns=5"),
        format!("{valid}extra=1\n"),
    ] {
        assert_ne!(bad, valid);
        assert!(decode_line(&bad).is_err(), "{bad}");
    }
    let duplicate = "multiview_request\tprotocol=2.197\trequest_id=r\taction=status\textra=1\n";
    assert!(decode_line(duplicate).is_err());
    let preview = "multiview_request\tprotocol=2.197\trequest_id=r\taction=preview\tslot=1\tview=multiview\tx=1\ty=0\twidth=2\theight=1\n";
    assert!(decode_line(preview).is_ok());
    for bad in [
        preview.replace("slot=1", "slot=3"),
        preview.replace("view=multiview", "view=sideways"),
        preview.replace("x=1", "x=2"),
        preview.replace("x=1", "x=01"),
        preview.replace("y=0", "y=1"),
        preview.replace("width=2", "width=0"),
        preview.replace("height=1", "height=361"),
        format!("{preview}extra=1\n"),
    ] {
        assert_ne!(bad, preview);
        assert!(decode_line(&bad).is_err(), "{bad}");
    }
    for response in [
        "multiview_response\tprotocol=2.197\trequest_id=r\tmultiviews=2~A~1~1~program~none~0~inline~-;1~B~1~1~preview~none~0~inline~-\n",
        "multiview_response\tprotocol=2.197\trequest_id=r\tmultiviews=1~A~1~1~program~none~0~inline~-;1~B~1~1~preview~none~0~inline~-\n",
        "multiview_response\tprotocol=2.197\trequest_id=r\tmultiviews=1~A~1~1~program~none~0~inline~-\textra=1\n",
        "multiview_response\tprotocol=2.197\trequest_id=r\tmultiviews=1~A~1~1~program~none~11~inline~-\n",
        "multiview_response\tprotocol=2.197\trequest_id=r\tmultiviews=1~A~1~1~program~none~0~inline~program\n",
    ] {
        assert!(decode_line(response).is_err(), "{response}");
    }
    let qoi = encode_qoi_rgb(2, 1, &[255, 0, 0, 0, 255, 0], 6, 3).unwrap();
    let part = &multiview_frame_parts(
        &server(),
        "r",
        1,
        WireMultiviewView::Multiview,
        7,
        2,
        1,
        &qoi,
    )[0];
    let valid_frame = encode_line(&WireMessage::MultiviewFrame(part.clone())).unwrap();
    for bad in [
        valid_frame.replace("slot=1", "slot=3"),
        valid_frame.replace("view=multiview", "view=sideways"),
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
    let mut assembler = MultiviewFrameAssembler::new();
    assert_eq!(
        assembler.push(&MultiviewFrameMessage {
            parts: 2,
            ..part.clone()
        }),
        Ok(None)
    );
    assert_eq!(
        assembler.push(&MultiviewFrameMessage {
            part: 1,
            parts: 2,
            view: WireMultiviewView::Confidence,
            ..part.clone()
        }),
        Err(fm_protocol::MonitorImageError::HeaderMismatch)
    );
}

#[test]
fn malformed_preview_responses_are_refused() {
    for response in [
        "multiview_response\tprotocol=2.197\trequest_id=r\tmultiviews=\tselected=0\n",
        "multiview_response\tprotocol=2.197\trequest_id=r\tmultiviews=\tselected=x\n",
        "multiview_response\tprotocol=2.197\trequest_id=r\tmultiviews=\tselected=07\n",
    ] {
        assert!(decode_line(response).is_err(), "{response}");
    }
}
