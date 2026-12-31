use serde_json::{json, Value as Json};

use super::{emit_human, Envelope};
use crate::shell::output::ShellError;

#[test]
fn human_partial_outcome_places_server_code_beside_outcome_code() {
    let mut stderr = Vec::new();
    let error = ShellError::OutcomeUnknownWithCode(Some(
        shamir_query_types::wire::WireFaultCode::ServerBusy,
    ));

    assert_eq!(emit_human(&mut stderr, "test", Err(error)), 7);
    let rendered = String::from_utf8(stderr).expect("human output is UTF-8");
    assert!(rendered.contains("outcome_unknown"), "{rendered}");
    assert!(rendered.contains("server_code  server_busy"), "{rendered}");
    assert!(rendered.contains("the server replied with a refusal whose effects may be partial; do not resend the request"), "{rendered}");
    assert!(
        !rendered.contains("the outcome is unknown: the reply was lost"),
        "{rendered}"
    );
}

#[test]
fn json_partial_outcome_places_server_code_beside_outcome_code() {
    let envelope = Envelope {
        version: 1,
        command: "test",
        kind: "error",
        op: None,
        node: &Json::Null,
        data: &Json::Null,
        code: Some("outcome_unknown"),
        message: Some("the server replied with a refusal whose effects may be partial; do not resend the request"),
        server_code: Some("server_busy"),
        retryable: Some(false),
    };
    let rendered = serde_json::to_value(envelope).expect("serializable envelope");

    assert_eq!(rendered["code"], json!("outcome_unknown"));
    assert_eq!(rendered["server_code"], json!("server_busy"));
    assert_eq!(rendered["retryable"], json!(false));
    assert_eq!(rendered["message"], json!("the server replied with a refusal whose effects may be partial; do not resend the request"));
    assert!(!rendered["message"]
        .as_str()
        .unwrap()
        .contains("reply was lost"));
}
