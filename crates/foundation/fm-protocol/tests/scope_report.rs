//! SW-010: scope monitor report telemetry round-trips at Protocol 2.193 and
//! is strict and bounded in both directions.

use fm_protocol::{
    CodecError, MAX_LINE_BYTES, MonitorFrameOrigin, SCOPE_REPORT_HISTOGRAM_CELLS,
    SCOPE_REPORT_PARADE_CELLS, SCOPE_REPORT_VECTORSCOPE_CELLS, SCOPE_REPORT_WAVEFORM_CELLS,
    ScopeReportMessage, ServerIdentity, WireMessage, WireScopeMonitorSettings, decode_line,
    encode_line,
};

fn server() -> ServerIdentity {
    ServerIdentity {
        engine_id: "engine-a".to_owned(),
        project_id: "project-a".to_owned(),
        state_epoch: 7,
        log_id: "log-a".to_owned(),
    }
}

fn grid(cells: usize, base: u16) -> Vec<u16> {
    (0..cells)
        .map(|index| {
            u16::try_from((index * 37) % 65_536)
                .unwrap()
                .wrapping_add(base)
        })
        .collect()
}

fn report(settings: WireScopeMonitorSettings) -> ScopeReportMessage {
    ScopeReportMessage {
        server: server(),
        sequence: 4,
        frame: 129,
        settings,
        origin: MonitorFrameOrigin::Simulated,
        waveform: settings.scopes[0].then(|| grid(SCOPE_REPORT_WAVEFORM_CELLS, 0)),
        parade: settings.scopes[1].then(|| grid(SCOPE_REPORT_PARADE_CELLS, 1)),
        vectorscope: settings.scopes[2].then(|| grid(SCOPE_REPORT_VECTORSCOPE_CELLS, 2)),
        histogram: settings.scopes[3].then(|| grid(SCOPE_REPORT_HISTOGRAM_CELLS, 3)),
    }
}

fn escaped(value: &str) -> String {
    use core::fmt::Write;
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            out.push(char::from(byte));
        } else {
            write!(out, "%{byte:02X}").unwrap();
        }
    }
    out
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    line.split('\t')
        .find_map(|entry| entry.strip_prefix(&format!("{name}=")))
        .map_or_else(
            || panic!("missing field {name} in {line}"),
            |value| value.strip_suffix('\n').unwrap_or(value),
        )
}

#[test]
fn scope_report_round_trips_every_selection() {
    for settings in [
        WireScopeMonitorSettings::default(),
        WireScopeMonitorSettings::from_tokens(
            "input:7;waveform,vectorscope;horizontal:6000:4000;15",
        )
        .unwrap(),
        WireScopeMonitorSettings::from_tokens("preview;-;-;3600").unwrap(),
    ] {
        let message = WireMessage::ScopeReport(report(settings));
        let line = encode_line(&message).unwrap();
        assert!(line.starts_with("scope_report\t"), "{line}");
        assert_eq!(field(&line, "sequence"), "4");
        assert_eq!(field(&line, "frame"), "129");
        assert_eq!(field(&line, "settings"), escaped(&settings.tokens()));
        assert_eq!(field(&line, "origin"), "simulated");
        assert_eq!(decode_line(&line).unwrap(), message);
    }
}

#[test]
fn the_worst_case_report_fits_one_wire_line() {
    let message = WireMessage::ScopeReport(ScopeReportMessage {
        waveform: Some(vec![u16::MAX; SCOPE_REPORT_WAVEFORM_CELLS]),
        parade: Some(vec![u16::MAX; SCOPE_REPORT_PARADE_CELLS]),
        vectorscope: Some(vec![u16::MAX; SCOPE_REPORT_VECTORSCOPE_CELLS]),
        histogram: Some(vec![u16::MAX; SCOPE_REPORT_HISTOGRAM_CELLS]),
        ..report(WireScopeMonitorSettings::default())
    });
    let line = encode_line(&message).unwrap();
    assert!(line.len() < MAX_LINE_BYTES, "{} bytes", line.len());
    assert_eq!(decode_line(&line).unwrap(), message);
}

#[test]
fn malformed_reports_are_rejected_on_encode_and_decode() {
    let valid = WireMessage::ScopeReport(report(WireScopeMonitorSettings::default()));
    let line = encode_line(&valid).unwrap();
    let waveform = field(&line, "waveform").to_owned();
    let histogram = field(&line, "histogram").to_owned();
    let parade = field(&line, "parade").to_owned();

    // A selected scope may not be omitted or malformed.
    for (name, value, replacement) in [
        ("waveform", waveform.as_str(), "-"),
        ("waveform", waveform.as_str(), "AAAA"),
        (
            "waveform",
            waveform.as_str(),
            &waveform[..waveform.len() - 2],
        ),
        ("parade", parade.as_str(), "!!!"),
        ("histogram", histogram.as_str(), "-"),
    ] {
        let malformed = line.replace(&format!("{name}={value}"), &format!("{name}={replacement}"));
        assert!(
            matches!(
                decode_line(&malformed),
                Err(CodecError::InvalidField { field, .. }) if field == name
            ),
            "{malformed}"
        );
    }

    let unselected = WireMessage::ScopeReport(report(
        WireScopeMonitorSettings::from_tokens("program;-;-;1").unwrap(),
    ));
    let line = encode_line(&unselected).unwrap();
    for name in ["waveform", "parade", "vectorscope", "histogram"] {
        assert_eq!(field(&line, name), "-");
        let malformed = line.replace(&format!("\t{name}=-"), &format!("\t{name}=AAAA"));
        assert!(
            matches!(
                decode_line(&malformed),
                Err(CodecError::InvalidField { field, .. }) if field == name
            ),
            "{malformed}"
        );
    }
    let bad_origin = line.replace("\torigin=simulated", "\torigin=unknown");
    assert!(matches!(
        decode_line(&bad_origin),
        Err(CodecError::InvalidField {
            field: "origin",
            ..
        })
    ));
    let bad_settings = line.replace(
        &format!("\tsettings={}", escaped("program;-;-;1")),
        &format!("\tsettings={}", escaped("program;-;horizontal:4000:5000;1")),
    );
    assert!(matches!(
        decode_line(&bad_settings),
        Err(CodecError::InvalidField {
            field: "settings",
            ..
        })
    ));

    let wrong = ScopeReportMessage {
        waveform: Some(vec![0; SCOPE_REPORT_WAVEFORM_CELLS + 1]),
        ..report(WireScopeMonitorSettings::default())
    };
    assert!(encode_line(&WireMessage::ScopeReport(wrong)).is_err());
    let missing = ScopeReportMessage {
        vectorscope: None,
        ..report(WireScopeMonitorSettings::default())
    };
    assert!(encode_line(&WireMessage::ScopeReport(missing)).is_err());
    let mut unexpected = report(WireScopeMonitorSettings::from_tokens("program;-;-;1").unwrap());
    unexpected.histogram = Some(vec![0; SCOPE_REPORT_HISTOGRAM_CELLS]);
    assert!(encode_line(&WireMessage::ScopeReport(unexpected)).is_err());
    let mut invalid_settings = report(WireScopeMonitorSettings::default());
    invalid_settings.settings.cadence_frames = 0;
    assert!(encode_line(&WireMessage::ScopeReport(invalid_settings)).is_err());
}
