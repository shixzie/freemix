//! Protocol 2.190 remote project bundle operations (RC-012).

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CodecError, MAX_PROJECT_BUNDLE_PATH_BYTES,
    MAX_PROJECT_BUNDLE_RECENT_ENTRIES, ProjectBundleOperation, ProjectBundleOutcome,
    ProjectBundleRecentEntry, ProjectBundleRecentState, ProjectBundleRequest,
    ProjectBundleResponse, ProtocolVersion, WireMessage, decode_line, encode_line,
};

fn request(operation: ProjectBundleOperation) -> WireMessage {
    WireMessage::ProjectBundleRequest(ProjectBundleRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "bundle-1".into(),
        operation,
    })
}

fn response(outcome: ProjectBundleOutcome) -> WireMessage {
    WireMessage::ProjectBundleResponse(ProjectBundleResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "bundle-1".into(),
        outcome,
    })
}

#[test]
fn project_bundle_requests_round_trip_exactly() {
    assert_eq!(CURRENT_PROTOCOL_VERSION, ProtocolVersion::new(2, 190));
    let export = request(ProjectBundleOperation::Export {
        source: "/tmp/source.freemix".into(),
        destination: "/tmp/dest.freemix".into(),
    });
    let line = encode_line(&export).unwrap();
    assert_eq!(
        line,
        "project_bundle_request\tprotocol=2.190\trequest_id=bundle-1\toperation=export\tsource=%2Ftmp%2Fsource.freemix\tdestination=%2Ftmp%2Fdest.freemix\n"
    );
    assert_eq!(decode_line(&line).unwrap(), export);

    let operations = [
        ProjectBundleOperation::Template {
            template: "/tmp/template.freemix".into(),
            destination: "/tmp/new.freemix".into(),
            name: "New Show".into(),
        },
        ProjectBundleOperation::Append {
            target: "/tmp/target.freemix".into(),
            source: "/tmp/source.freemix".into(),
        },
        ProjectBundleOperation::Relink {
            path: "/tmp/show.freemix".into(),
            search: vec!["/tmp/media-one".into(), "/tmp/media;two".into()],
            apply: true,
        },
        ProjectBundleOperation::Relink {
            path: "/tmp/show.freemix".into(),
            search: Vec::new(),
            apply: false,
        },
        ProjectBundleOperation::RecentList {
            file: "/tmp/recent.json".into(),
        },
        ProjectBundleOperation::RecentAdd {
            file: "/tmp/recent.json".into(),
            project: "/tmp/show.freemix".into(),
            capacity: 12,
        },
        ProjectBundleOperation::RecentRemove {
            file: "/tmp/recent.json".into(),
            project: "/tmp/show.freemix".into(),
        },
        ProjectBundleOperation::RecentPrune {
            file: "/tmp/recent.json".into(),
        },
    ];
    for operation in operations {
        let message = request(operation);
        let line = encode_line(&message).unwrap();
        assert_eq!(decode_line(&line).unwrap(), message);
    }
}

#[test]
fn project_bundle_outcomes_round_trip_exactly() {
    let outcomes = [
        ProjectBundleOutcome::Exported {
            project_id: "42".into(),
            name: "Exported Show".into(),
            assets: 3,
            bytes: 4096,
        },
        ProjectBundleOutcome::Appended {
            inputs: 2,
            scenes: 1,
            audio_buses: 7,
            outputs: 2,
            stream_targets: 1,
            assets: 4,
            renamed: 1,
            skipped: 2,
        },
        ProjectBundleOutcome::Relinked {
            resolved: 3,
            unresolved: 1,
            relinked: 3,
            imported_bytes: 900,
            applied: true,
        },
        ProjectBundleOutcome::Relinked {
            resolved: 0,
            unresolved: 2,
            relinked: 0,
            imported_bytes: 0,
            applied: false,
        },
        ProjectBundleOutcome::Recent {
            capacity: 20,
            total: 2,
            truncated: false,
            entries: vec![
                ProjectBundleRecentEntry {
                    path: "/tmp/a;~.freemix".into(),
                    name: "A; ~ Show".into(),
                    opened_at_unix_ms: 1_700_000_000_000,
                    state: ProjectBundleRecentState::Available,
                },
                ProjectBundleRecentEntry {
                    path: "/tmp/b.freemix".into(),
                    name: "B".into(),
                    opened_at_unix_ms: 1,
                    state: ProjectBundleRecentState::NotABundle,
                },
            ],
            removed: vec!["/tmp/gone;.freemix".into()],
            removed_total: 1,
        },
    ];
    for outcome in outcomes {
        let message = response(outcome);
        let line = encode_line(&message).unwrap();
        assert_eq!(decode_line(&line).unwrap(), message);
    }

    let exported = response(ProjectBundleOutcome::Exported {
        project_id: "42".into(),
        name: "Show".into(),
        assets: 1,
        bytes: 2,
    });
    assert_eq!(
        encode_line(&exported).unwrap(),
        "project_bundle_response\tprotocol=2.190\trequest_id=bundle-1\toutcome=exported\tproject_id=42\tname=Show\tassets=1\tbytes=2\n"
    );
}

#[test]
fn project_bundle_records_are_strict() {
    let valid = format!(
        "project_bundle_request\tprotocol={CURRENT_PROTOCOL_VERSION}\trequest_id=r\toperation=export\tsource=%2Ftmp%2Fs\tdestination=%2Ftmp%2Fd\n"
    );
    assert!(decode_line(&valid).is_ok());
    let long_path = format!("/{}", "a".repeat(MAX_PROJECT_BUNDLE_PATH_BYTES));
    for bad in [
        "project_bundle_request\trequest_id=r\toperation=export\tsource=%2Ftmp%2Fs\tdestination=%2Ftmp%2Fd\n".to_owned(),
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=export\tsource=%2Ftmp%2Fs\tdestination=%2Ftmp%2Fd\textra=1\n".to_owned(),
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=missing\tsource=%2Ftmp%2Fs\n".to_owned(),
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=export\tsource=relative\tdestination=%2Ftmp%2Fd\n".to_owned(),
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=export\tsource=%2Ftmp%2Fs%00\tdestination=%2Ftmp%2Fd\n".to_owned(),
        format!("project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=export\tsource={long_path}\tdestination=%2Ftmp%2Fd\n"),
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=relink\tpath=%2Ftmp%2Fs\tsearch=%2Ftmp%2Fa\tapply=2\n".to_owned(),
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=relink\tpath=%2Ftmp%2Fs\tsearch=%2Ftmp%2Fa;relative\tapply=1\n".to_owned(),
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=recent_add\tfile=%2Ftmp%2Fr\tproject=%2Ftmp%2Fs\tcapacity=0\n".to_owned(),
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=recent_add\tfile=%2Ftmp%2Fr\tproject=%2Ftmp%2Fs\tcapacity=101\n".to_owned(),
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=recent_add\tfile=%2Ftmp%2Fr\tproject=%2Ftmp%2Fs\tcapacity=01\n".to_owned(),
    ] {
        assert!(decode_line(&bad).is_err(), "{bad:?}");
    }
    assert!(matches!(
        decode_line(
            "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=export\tsource=rel\tdestination=%2Ftmp%2Fd\n"
        ),
        Err(CodecError::InvalidField {
            field: "source",
            ..
        })
    ));
    let search = (0..=32)
        .map(|index| format!("%2Ftmp%2F{index}"))
        .collect::<Vec<_>>()
        .join(";");
    let too_many = format!(
        "project_bundle_request\tprotocol=2.190\trequest_id=r\toperation=relink\tpath=%2Ftmp%2Fs\tsearch={search}\tapply=1\n"
    );
    assert!(matches!(
        decode_line(&too_many),
        Err(CodecError::TooManyItems("search"))
    ));

    for bad in [
        "project_bundle_response\tprotocol=2.190\trequest_id=r\toutcome=exported\tproject_id=1\tname=x\tassets=1\n".to_owned(),
        "project_bundle_response\tprotocol=2.190\trequest_id=r\toutcome=relinked\tresolved=1\tunresolved=0\trelinked=1\timported_bytes=0\tapplied=yes\n".to_owned(),
        "project_bundle_response\tprotocol=2.190\trequest_id=r\toutcome=recent\tcapacity=20\ttotal=0\ttruncated=0\tentries=\tremoved=\textra=1\n".to_owned(),
        "project_bundle_response\tprotocol=2.190\trequest_id=r\toutcome=recent\tcapacity=20\ttotal=1\ttruncated=0\tentries=%2Ftmp%2Fa~A~not-a-time~available\tremoved=\n".to_owned(),
        "project_bundle_response\tprotocol=2.190\trequest_id=r\toutcome=recent\tcapacity=20\ttotal=1\ttruncated=0\tentries=%2Ftmp%2Fa~A~1~unknown\tremoved=\n".to_owned(),
        "project_bundle_response\tprotocol=2.190\trequest_id=r\toutcome=unknown\n".to_owned(),
    ] {
        assert!(decode_line(&bad).is_err(), "{bad:?}");
    }

    let entries = (0..=MAX_PROJECT_BUNDLE_RECENT_ENTRIES)
        .map(|index| ProjectBundleRecentEntry {
            path: format!("/tmp/{index}.freemix"),
            name: format!("Show {index}"),
            opened_at_unix_ms: 1,
            state: ProjectBundleRecentState::Missing,
        })
        .collect::<Vec<_>>();
    let too_many_entries = response(ProjectBundleOutcome::Recent {
        capacity: 100,
        total: 17,
        truncated: false,
        entries,
        removed: Vec::new(),
        removed_total: 0,
    });
    assert_eq!(
        encode_line(&too_many_entries),
        Err(CodecError::TooManyItems("entries"))
    );
}
