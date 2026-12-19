//! RC-012 controlled live project switch wire records (Protocol 2.191).

use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CodecError, MAX_PROJECT_BUNDLE_PATH_BYTES, ProjectSwitchKind,
    ProjectSwitchOperation, ProjectSwitchRequest, ProjectSwitchResponse, ProtocolVersion,
    ServerIdentity, WireMessage, decode_line, encode_line,
};

fn server() -> ServerIdentity {
    ServerIdentity {
        engine_id: "project-42".into(),
        project_id: "42".into(),
        state_epoch: 7,
        log_id: "project-42-log".into(),
    }
}

fn request(operation: ProjectSwitchOperation) -> WireMessage {
    WireMessage::ProjectSwitchRequest(ProjectSwitchRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "switch-1".into(),
        operation,
    })
}

fn response(kind: ProjectSwitchKind, target_bundle: &str) -> WireMessage {
    WireMessage::ProjectSwitchResponse(ProjectSwitchResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "switch-1".into(),
        kind,
        target_bundle: target_bundle.into(),
        target_identity: server(),
        target_revision: 12,
    })
}

#[test]
fn project_switch_requests_and_responses_round_trip_exactly() {
    assert_eq!(CURRENT_PROTOCOL_VERSION, ProtocolVersion::new(2, 197));
    let reload = request(ProjectSwitchOperation::Reload);
    let line = encode_line(&reload).unwrap();
    assert_eq!(
        line,
        "project_switch_request\tprotocol=2.197\trequest_id=switch-1\toperation=reload\n"
    );
    assert_eq!(decode_line(&line).unwrap(), reload);

    for operation in [
        ProjectSwitchOperation::Reload,
        ProjectSwitchOperation::Restore,
        ProjectSwitchOperation::Open {
            bundle: "/tmp/next show.freemix".into(),
        },
    ] {
        let message = request(operation.clone());
        let line = encode_line(&message).unwrap();
        assert_eq!(decode_line(&line).unwrap(), message);
        let encoded_response = response(
            operation.kind(),
            match operation {
                ProjectSwitchOperation::Open { .. } => "/tmp/next show.freemix",
                _ => "/tmp/served.freemix",
            },
        );
        let line = encode_line(&encoded_response).unwrap();
        assert_eq!(decode_line(&line).unwrap(), encoded_response);
    }

    let open = request(ProjectSwitchOperation::Open {
        bundle: "/tmp/next.freemix".into(),
    });
    assert_eq!(
        encode_line(&open).unwrap(),
        "project_switch_request\tprotocol=2.197\trequest_id=switch-1\toperation=open\tbundle=%2Ftmp%2Fnext.freemix\n"
    );
    let response = response(ProjectSwitchKind::Open, "/tmp/next.freemix");
    assert_eq!(
        encode_line(&response).unwrap(),
        "project_switch_response\tprotocol=2.197\trequest_id=switch-1\toperation=open\ttarget_bundle=%2Ftmp%2Fnext.freemix\tengine_id=project-42\tproject_id=42\tstate_epoch=7\tlog_id=project-42-log\ttarget_revision=12\n"
    );
}

#[test]
fn project_switch_tokens_are_exact() {
    assert_eq!(ProjectSwitchOperation::Reload.token(), "reload");
    assert_eq!(
        ProjectSwitchOperation::Reload.kind(),
        ProjectSwitchKind::Reload
    );
    assert_eq!(ProjectSwitchOperation::Restore.token(), "restore");
    assert_eq!(
        ProjectSwitchOperation::Restore.kind(),
        ProjectSwitchKind::Restore
    );
    let open = ProjectSwitchOperation::Open {
        bundle: "/tmp/next.freemix".into(),
    };
    assert_eq!(open.token(), "open");
    assert_eq!(open.kind(), ProjectSwitchKind::Open);
    for (kind, token) in [
        (ProjectSwitchKind::Reload, "reload"),
        (ProjectSwitchKind::Restore, "restore"),
        (ProjectSwitchKind::Open, "open"),
    ] {
        assert_eq!(kind.token(), token);
        assert_eq!(ProjectSwitchKind::from_token(token), Some(kind));
    }
    assert_eq!(ProjectSwitchKind::from_token("swap"), None);
}

#[test]
fn project_switch_requests_refuse_missing_unknown_or_invalid_fields() {
    let valid =
        "protocol=2.197\trequest_id=switch-1\toperation=open\tbundle=%2Ftmp%2Fnext.freemix\n";
    assert!(decode_line(&format!("project_switch_request\t{valid}")).is_ok());
    let long_path = format!("/{}", "x".repeat(MAX_PROJECT_BUNDLE_PATH_BYTES));
    for bad in [
        "project_switch_request\trequest_id=switch-1\toperation=reload\n".to_owned(),
        "project_switch_request\tprotocol=2.197\toperation=reload\n".to_owned(),
        "project_switch_request\tprotocol=2.197\trequest_id=switch-1\n".to_owned(),
        "project_switch_request\tprotocol=2.197\trequest_id=bad id\toperation=reload\n"
            .to_owned(),
        "project_switch_request\tprotocol=2.197\trequest_id=switch-1\toperation=swap\n".to_owned(),
        "project_switch_request\tprotocol=2.197\trequest_id=switch-1\toperation=open\n".to_owned(),
        "project_switch_request\tprotocol=2.197\trequest_id=switch-1\toperation=reload\tbundle=%2Ftmp%2Fnext.freemix\n".to_owned(),
        "project_switch_request\tprotocol=2.197\trequest_id=switch-1\toperation=open\tbundle=relative\n".to_owned(),
        "project_switch_request\tprotocol=2.197\trequest_id=switch-1\toperation=open\tbundle=%2Ftmp%2Fa%00\n".to_owned(),
        format!(
            "project_switch_request\tprotocol=2.197\trequest_id=switch-1\toperation=open\tbundle={long_path}\n"
        ),
        format!("project_switch_request\t{valid}").trim_end_matches('\n').to_owned() + "\textra=1\n",
    ] {
        assert!(decode_line(&bad).is_err(), "{bad:?}");
    }
}

#[test]
fn project_switch_responses_refuse_missing_unknown_or_invalid_fields() {
    let identity = "engine_id=project-42\tproject_id=42\tstate_epoch=7\tlog_id=project-42-log";
    let valid = format!(
        "project_switch_response\tprotocol=2.197\trequest_id=switch-1\toperation=reload\ttarget_bundle=%2Ftmp%2Fserved.freemix\t{identity}\ttarget_revision=12\n"
    );
    assert!(decode_line(&valid).is_ok());
    let replace = |old: &str, new: &str| valid.replacen(old, new, 1);
    for bad in [
        replace("protocol=2.197\t", ""),
        replace("request_id=switch-1\t", ""),
        replace("operation=reload\t", ""),
        replace("operation=reload", "operation=swap"),
        replace(
            "target_bundle=%2Ftmp%2Fserved.freemix",
            "target_bundle=relative",
        ),
        replace(&format!("\t{identity}"), ""),
        replace("engine_id=project-42\t", ""),
        replace("state_epoch=7\t", ""),
        replace("log_id=project-42-log\t", ""),
        replace("target_revision=12\n", "target_revision=012\n"),
        replace("target_revision=12\n", "target_revision=12\textra=1\n"),
    ] {
        assert!(decode_line(&bad).is_err(), "{bad:?}");
    }
    assert_eq!(
        decode_line(&replace("state_epoch=7", "state_epoch=x")),
        Err(CodecError::InvalidField {
            field: "state_epoch",
            value: "x".into(),
        })
    );
    let invalid_request_id = ProjectSwitchRequest {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "bad id".into(),
        operation: ProjectSwitchOperation::Reload,
    };
    assert!(encode_line(&WireMessage::ProjectSwitchRequest(invalid_request_id)).is_err());
    let relative_target = ProjectSwitchResponse {
        protocol: CURRENT_PROTOCOL_VERSION,
        request_id: "switch-1".into(),
        kind: ProjectSwitchKind::Open,
        target_bundle: "relative.freemix".into(),
        target_identity: server(),
        target_revision: 1,
    };
    assert!(encode_line(&WireMessage::ProjectSwitchResponse(relative_target)).is_err());
}
