//! GX-003: protocol crawl commands and state round-trip at Protocol 2.181.

use core::num::NonZeroU128;

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CommandMessage, CommandPayload, CrawlOperation, CrawlStateRequest,
    CrawlStateResponse, WireInputId, WireMessage, decode_line, encode_line,
};

fn input(value: u128) -> WireInputId {
    WireInputId::new(NonZeroU128::new(value).unwrap())
}

fn message(operation: CrawlOperation) -> WireMessage {
    WireMessage::Command(CommandMessage {
        protocol: CURRENT_PROTOCOL_VERSION,
        id: "01K:crawl".to_owned(),
        idempotency_key: "operator-7:01K-crawl".to_owned(),
        expected_revision: Some(5),
        deadline_ms: Some(500),
        payload: CommandPayload::Crawl {
            input: input(9),
            operation,
        },
    })
}

#[test]
fn crawl_text_and_state_round_trip() {
    let command = message(CrawlOperation::SetTexts {
        texts: vec!["First headline".into(), "Second headline".into()],
    });
    let line = encode_line(&command).unwrap();
    assert!(line.contains("payload=crawl"), "{line}");
    assert!(line.contains("action=set_texts"), "{line}");
    assert_eq!(decode_line(&line).unwrap(), command);

    let document_command = message(CrawlOperation::SetDocument {
        document: "freemix-crawl 1\nmode roll\n".into(),
    });
    let line = encode_line(&document_command).unwrap();
    assert!(line.contains("action=set_document"), "{line}");
    assert_eq!(decode_line(&line).unwrap(), document_command);

    let request = WireMessage::CrawlStateRequest(CrawlStateRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "crawl-1".into(),
        input: input(9),
    });
    let line = encode_line(&request).unwrap();
    assert_eq!(decode_line(&line).unwrap(), request);

    let document = "freemix-crawl 1\nmode crawl\nbounds 0 0 320 40\nspeed 60 1\nframe_rate 25 1\nstart_frame 0\nseparator x7c\ngap 16\nfont x53616e73 20\nfill ffffffff\nopacity 255\nalign start start\nitem x6f6e65 - -\n";
    let response = WireMessage::CrawlStateResponse(CrawlStateResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "crawl-1".into(),
        input: input(9),
        frame: 30,
        distance_px: 72,
        document: Some(document.into()),
        texts: vec!["one".into()],
    });
    let line = encode_line(&response).unwrap();
    assert!(
        line.starts_with("crawl_state_response\tprotocol="),
        "{line}"
    );
    assert_eq!(decode_line(&line).unwrap(), response);

    let absent = WireMessage::CrawlStateResponse(CrawlStateResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "crawl-2".into(),
        input: input(9),
        frame: 0,
        distance_px: 0,
        document: None,
        texts: Vec::new(),
    });
    let line = encode_line(&absent).unwrap();
    assert_eq!(decode_line(&line).unwrap(), absent);
}

#[test]
fn malformed_crawl_records_are_refused() {
    for line in [
        "command\tprotocol=2.189\tid=a\tidempotency_key=k\tpayload=crawl\tinput=9\taction=set_texts\ttexts=!!!\n",
        "command\tprotocol=2.189\tid=a\tidempotency_key=k\tpayload=crawl\tinput=9\taction=unknown\n",
        "crawl_state_response\tprotocol=2.189\trequest_id=r\tinput=9\tframe=01\tdistance_px=0\tcrawl_texts=\n",
        "crawl_state_response\tprotocol=2.189\trequest_id=r\tinput=9\tframe=0\tdistance_px=0\tcrawl_texts=\textra=1\n",
    ] {
        assert!(decode_line(line).is_err(), "{line:?}");
    }
}
