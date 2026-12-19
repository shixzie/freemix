//! RC-012 project recovery wire records: Protocol 2.188
//! `project_recovery_status` and Protocol 2.189 on-demand
//! `project_recovery_request` / `project_recovery_response`.

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CodecError, ProjectRecoveryOperation, ProjectRecoveryRequest,
    ProjectRecoveryResponse, ProjectRecoveryStatusMessage, ProtocolVersion, ServerIdentity,
    WireMessage, decode_line, encode_line,
};

fn server() -> ServerIdentity {
    ServerIdentity {
        engine_id: "engine-a".into(),
        project_id: "project-a".into(),
        state_epoch: 7,
        log_id: "log-a".into(),
    }
}

fn status() -> ProjectRecoveryStatusMessage {
    ProjectRecoveryStatusMessage {
        server: server(),
        autosave_interval_seconds: 300,
        autosave_generations: 2,
        latest_autosave_generation: Some(2),
        startup_recovered_generation: Some(1),
        startup_recovered_revision: Some(4),
        startup_rejected_generations: 1,
    }
}

fn message(status: ProjectRecoveryStatusMessage) -> WireMessage {
    WireMessage::ProjectRecoveryStatus(status)
}

#[test]
fn project_recovery_status_is_exact_and_optional_fields_are_omitted() {
    assert_eq!(CURRENT_PROTOCOL_VERSION, ProtocolVersion::new(2, 196));
    let full = message(status());
    let line = encode_line(&full).unwrap();
    assert_eq!(
        line,
        "project_recovery_status\tengine_id=engine-a\tproject_id=project-a\tstate_epoch=7\tlog_id=log-a\tautosave_interval_seconds=300\tautosave_generations=2\tlatest_autosave_generation=2\tstartup_recovered_generation=1\tstartup_recovered_revision=4\tstartup_rejected_generations=1\n"
    );
    assert_eq!(decode_line(&line).unwrap(), full);

    let fresh = message(ProjectRecoveryStatusMessage {
        autosave_interval_seconds: 0,
        autosave_generations: 0,
        latest_autosave_generation: None,
        startup_recovered_generation: None,
        startup_recovered_revision: None,
        startup_rejected_generations: 0,
        ..status()
    });
    let line = encode_line(&fresh).unwrap();
    assert_eq!(
        line,
        "project_recovery_status\tengine_id=engine-a\tproject_id=project-a\tstate_epoch=7\tlog_id=log-a\tautosave_interval_seconds=0\tautosave_generations=0\tstartup_rejected_generations=0\n"
    );
    assert_eq!(decode_line(&line).unwrap(), fresh);
}

#[test]
fn project_recovery_status_refuses_missing_or_malformed_fields() {
    let server = "engine_id=engine-a\tproject_id=project-a\tstate_epoch=7\tlog_id=log-a";
    let line = |fields: &str| format!("project_recovery_status\t{server}\t{fields}\n");
    let decode = |fields: &str| decode_line(&line(fields));
    let valid =
        "autosave_interval_seconds=0\tautosave_generations=0\tstartup_rejected_generations=0";
    assert!(decode(valid).is_ok());
    for omitted in [
        "autosave_interval_seconds=0\tautosave_generations=0",
        "autosave_interval_seconds=0\tstartup_rejected_generations=0",
        "autosave_generations=0\tstartup_rejected_generations=0",
    ] {
        assert!(decode(omitted).is_err(), "{omitted}");
    }
    assert_eq!(
        decode(
            "autosave_interval_seconds=0300\tautosave_generations=0\tstartup_rejected_generations=0"
        ),
        Err(CodecError::InvalidField {
            field: "autosave_interval_seconds",
            value: "0300".into(),
        })
    );
    for (field, bad) in [
        ("autosave_interval_seconds", "-1"),
        ("autosave_generations", "4294967296"),
        ("startup_rejected_generations", "x"),
    ] {
        let fields = valid
            .split('\t')
            .map(|entry| {
                if entry.starts_with(&format!("{field}=")) {
                    format!("{field}={bad}")
                } else {
                    entry.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\t");
        assert_eq!(
            decode(&fields),
            Err(CodecError::InvalidField {
                field,
                value: bad.into(),
            })
        );
    }
    for field in [
        "latest_autosave_generation",
        "startup_recovered_generation",
        "startup_recovered_revision",
    ] {
        let fields = format!("{valid}\t{field}=01");
        assert_eq!(
            decode(&fields),
            Err(CodecError::InvalidField {
                field,
                value: "01".into(),
            })
        );
    }
    assert!(decode_line(&format!("{valid}\n")).is_err());
}

#[test]
fn project_recovery_request_and_response_are_exact() {
    assert_eq!(
        ProjectRecoveryOperation::ALL.map(ProjectRecoveryOperation::token),
        ["status", "autosave", "save"]
    );
    for operation in ProjectRecoveryOperation::ALL {
        assert_eq!(
            ProjectRecoveryOperation::from_token(operation.token()),
            Some(operation)
        );
    }
    assert_eq!(ProjectRecoveryOperation::from_token("restore"), None);

    let request = WireMessage::ProjectRecoveryRequest(ProjectRecoveryRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "cli-project-recovery-1".into(),
        operation: ProjectRecoveryOperation::Autosave,
    });
    let line = encode_line(&request).unwrap();
    assert_eq!(
        line,
        "project_recovery_request\tprotocol=2.196\trequest_id=cli-project-recovery-1\toperation=autosave\n"
    );
    assert_eq!(decode_line(&line).unwrap(), request);

    let response = WireMessage::ProjectRecoveryResponse(ProjectRecoveryResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "cli-project-recovery-1".into(),
        status: status(),
        written_generation: Some(3),
        saved_revision: None,
    });
    let line = encode_line(&response).unwrap();
    assert_eq!(
        line,
        "project_recovery_response\tprotocol=2.196\trequest_id=cli-project-recovery-1\tengine_id=engine-a\tproject_id=project-a\tstate_epoch=7\tlog_id=log-a\tautosave_interval_seconds=300\tautosave_generations=2\tlatest_autosave_generation=2\tstartup_recovered_generation=1\tstartup_recovered_revision=4\tstartup_rejected_generations=1\twritten_generation=3\n"
    );
    assert_eq!(decode_line(&line).unwrap(), response);

    let fresh = WireMessage::ProjectRecoveryResponse(ProjectRecoveryResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "cli-project-recovery-2".into(),
        status: ProjectRecoveryStatusMessage {
            autosave_interval_seconds: 0,
            autosave_generations: 0,
            latest_autosave_generation: None,
            startup_recovered_generation: None,
            startup_recovered_revision: None,
            startup_rejected_generations: 0,
            ..status()
        },
        written_generation: None,
        saved_revision: Some(9),
    });
    let line = encode_line(&fresh).unwrap();
    assert_eq!(
        line,
        "project_recovery_response\tprotocol=2.196\trequest_id=cli-project-recovery-2\tengine_id=engine-a\tproject_id=project-a\tstate_epoch=7\tlog_id=log-a\tautosave_interval_seconds=0\tautosave_generations=0\tstartup_rejected_generations=0\tsaved_revision=9\n"
    );
    assert_eq!(decode_line(&line).unwrap(), fresh);
}

#[test]
fn project_recovery_request_and_response_refuse_malformed_fields() {
    let server = "engine_id=engine-a\tproject_id=project-a\tstate_epoch=7\tlog_id=log-a";
    let valid_request = "protocol=2.196\trequest_id=rec-1\toperation=status\n";
    assert!(decode_line(&format!("project_recovery_request\t{valid_request}")).is_ok());
    for bad in [
        "project_recovery_request\trequest_id=rec-1\toperation=status\n",
        "project_recovery_request\tprotocol=2.196\toperation=status\n",
        "project_recovery_request\tprotocol=2.196\trequest_id=rec-1\n",
        "project_recovery_request\tprotocol=2.196\trequest_id=bad id\toperation=status\n",
        "project_recovery_request\tprotocol=2.196\trequest_id=rec-1\toperation=restore\n",
        "project_recovery_request\tprotocol=x\trequest_id=rec-1\toperation=status\n",
        "project_recovery_request\tprotocol=2.196\trequest_id=rec-1\toperation=status\textra=1\n",
    ] {
        assert!(decode_line(bad).is_err(), "{bad:?}");
    }

    let valid_response = format!(
        "project_recovery_response\tprotocol=2.196\trequest_id=rec-1\t{server}\tautosave_interval_seconds=0\tautosave_generations=0\tstartup_rejected_generations=0\n"
    );
    assert!(decode_line(&valid_response).is_ok());
    for bad in [
        format!(
            "project_recovery_response\trequest_id=rec-1\t{server}\tautosave_interval_seconds=0\tautosave_generations=0\tstartup_rejected_generations=0\n"
        ),
        format!(
            "project_recovery_response\tprotocol=2.196\t{server}\tautosave_interval_seconds=0\tautosave_generations=0\tstartup_rejected_generations=0\n"
        ),
        format!(
            "project_recovery_response\tprotocol=2.196\trequest_id=rec-1\t{server}\tautosave_interval_seconds=0\tautosave_generations=0\n"
        ),
        format!(
            "project_recovery_response\tprotocol=2.196\trequest_id=rec-1\t{server}\tautosave_interval_seconds=0\tautosave_generations=0\tstartup_rejected_generations=0\twritten_generation=03\n"
        ),
        format!(
            "project_recovery_response\tprotocol=2.196\trequest_id=rec-1\t{server}\tautosave_interval_seconds=0\tautosave_generations=0\tstartup_rejected_generations=0\tsaved_revision=03\n"
        ),
    ] {
        assert!(decode_line(&bad).is_err(), "{bad:?}");
    }
}
