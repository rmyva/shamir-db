//! Deterministic serde tests for the `ListActivity` DTOs (R4b step 1).
//!
//! Fixed fixtures only — no randomness, no timing: the assertions pin the
//! exact wire shape (numeric row variant and member ids, snake_case state
//! enums, transparent `RequestExecId`) so a shape change is a conscious
//! protocol change.

use serde_json::json;

use crate::admin::activity::{
    ActivityKind, ActivityPage, ActivityRequestState, ActivityRow, ActivityScope, ActivityTxState,
    CancelOutcome, ListActivityReq, RequestExecId,
};
use crate::batch::BatchOp;
use crate::wire::DbResponse;

fn full_request() -> ListActivityReq {
    ListActivityReq {
        scope: ActivityScope::Own,
        kind: ActivityKind::Requests,
        limit: Some(64),
        continuation: Some("req:42:7".to_string()),
    }
}

#[test]
fn list_activity_req_wire_shape_is_untagged_payload() {
    let value = serde_json::to_value(full_request()).expect("serialize");
    assert_eq!(
        value,
        json!({
            "scope": "own",
            "kind": "requests",
            "limit": 64,
            "continuation": "req:42:7",
        })
    );
}

#[test]
fn list_activity_req_omits_unset_options() {
    let request = ListActivityReq {
        scope: ActivityScope::All,
        kind: ActivityKind::All,
        limit: None,
        continuation: None,
    };
    let value = serde_json::to_value(request).expect("serialize");
    assert_eq!(
        value,
        json!({
            "scope": "all",
            "kind": "all",
        })
    );
}

#[test]
fn list_activity_req_msgpack_round_trips() {
    let request = full_request();
    let bytes = rmp_serde::to_vec_named(&request).expect("encode");
    let decoded: ListActivityReq = rmp_serde::from_slice(&bytes).expect("decode");
    assert_eq!(decoded, request);
}

#[test]
fn list_activity_req_rejects_unknown_fields() {
    let bytes = rmp_serde::to_vec_named(&json!({
        "scope": "all",
        "kind": "all",
        "filter_value": "secret-literal",
    }))
    .expect("encode");
    let result: Result<ListActivityReq, _> = rmp_serde::from_slice(&bytes);
    assert!(result.is_err(), "unknown fields must be denied");
}

#[test]
fn list_activity_req_requires_scope_and_kind() {
    let bytes = rmp_serde::to_vec_named(&json!({
        "kind": "all",
    }))
    .expect("encode");
    let result: Result<ListActivityReq, _> = rmp_serde::from_slice(&bytes);
    assert!(result.is_err(), "missing scope must be rejected");
    let bytes = rmp_serde::to_vec_named(&json!({
        "scope": "own",
    }))
    .expect("encode");
    let result: Result<ListActivityReq, _> = rmp_serde::from_slice(&bytes);
    assert!(result.is_err(), "missing kind must be rejected");
}

fn sample_rows() -> Vec<ActivityRow> {
    vec![
        ActivityRow::Session {
            session_handle: 1,
            user: "alice".to_string(),
            transport: "tcp".to_string(),
            created_at_ns: 1_700_000_000_000_000_000,
            idle_ns: 250_000_000,
            open_transactions: 1,
            open_cursors: 2,
        },
        ActivityRow::Request {
            request_exec_id: RequestExecId(42),
            session_handle: Some(1),
            user: "alice".to_string(),
            db: "main".to_string(),
            op_kind: "read".to_string(),
            state: ActivityRequestState::Running,
            elapsed_ns: 12_345,
        },
        ActivityRow::Transaction {
            tx_handle: 7,
            session_handle: 1,
            user: "alice".to_string(),
            state: ActivityTxState::AwaitingCommit,
            idle_ns: 900_000,
        },
        ActivityRow::Cursor {
            cursor_id: 11,
            session_handle: 1,
            user: "alice".to_string(),
            table: "users".to_string(),
            pinned_version: 321,
            open_ns: 45_000,
        },
    ]
}

/// Build a request row with the given optional session handle so each
/// case below enumerates every real field (enum variants cannot be
/// functional-update constructed).
fn request_row(session_handle: Option<u64>) -> ActivityRow {
    ActivityRow::Request {
        request_exec_id: RequestExecId(7),
        session_handle,
        user: "alice".to_string(),
        db: "main".to_string(),
        op_kind: "read".to_string(),
        state: ActivityRequestState::Running,
        elapsed_ns: 1,
    }
}

#[test]
fn request_row_session_handle_present_vs_absent_on_wire() {
    for session_handle in [Some(1), None] {
        let row = request_row(session_handle);
        let bytes = crate::wire::codec::wire_encode(&row).expect("encode");
        let value = rmpv::decode::read_value(&mut &bytes[..]).expect("numeric MessagePack");
        // {Request: {0: exec id, 1: session handle, ..}}: an absent handle
        // omits member 1 entirely (no nil placeholder).
        let fields = value.as_map().expect("row envelope")[0]
            .1
            .as_map()
            .expect("row members");
        let handle = fields
            .iter()
            .find(|(key, _)| key.as_u64() == Some(1))
            .map(|(_, handle)| handle.as_u64());
        assert_eq!(handle, session_handle.map(Some));
        let decoded: ActivityRow = crate::wire::codec::wire_decode(&bytes).expect("decode");
        assert_eq!(decoded, row);
    }
}

#[test]
fn activity_request_state_vocabulary_is_pinned() {
    assert_eq!(
        serde_json::to_value(ActivityRequestState::Running).unwrap(),
        json!("running")
    );
    assert_eq!(
        serde_json::to_value(ActivityRequestState::Done).unwrap(),
        json!("done")
    );
    for (state, name) in [
        (ActivityRequestState::Committing, "committing"),
        (ActivityRequestState::Cancelled, "cancelled"),
        (ActivityRequestState::WaitingLock, "waiting_lock"),
        (
            ActivityRequestState::WaitingVisibility,
            "waiting_visibility",
        ),
        (ActivityRequestState::WaitingBudget, "waiting_budget"),
    ] {
        let wire = json!(name);
        assert_eq!(serde_json::to_value(state).expect("encode state"), wire);
        let decoded = serde_json::from_value::<ActivityRequestState>(wire).expect("decode state");
        assert_eq!(decoded, state);
    }
    assert_eq!(
        serde_json::to_value(ActivityTxState::Active).unwrap(),
        json!("active")
    );
    assert_eq!(
        serde_json::to_value(ActivityTxState::AwaitingCommit).unwrap(),
        json!("awaiting_commit")
    );
    assert_eq!(
        serde_json::to_value(ActivityTxState::ExpiredPendingReap).unwrap(),
        json!("expired_pending_reap")
    );
}

#[test]
fn request_exec_id_is_wire_transparent() {
    assert_eq!(
        serde_json::to_value(RequestExecId(42)).expect("serialize"),
        json!(42)
    );
}

#[test]
fn activity_page_round_trips_with_and_without_continuation() {
    for continuation in [Some("cursors:9:15".to_string()), None] {
        let page = ActivityPage::new(sample_rows(), continuation);
        let bytes = rmp_serde::to_vec_named(&page).expect("encode");
        let decoded: ActivityPage = rmp_serde::from_slice(&bytes).expect("decode");
        assert_eq!(decoded, page);
    }
    let exhausted = ActivityPage::new(Vec::new(), None);
    let value = serde_json::to_value(&exhausted).expect("serialize");
    assert!(
        value.get("continuation").is_none(),
        "exhausted page must omit the continuation key"
    );
}

#[test]
fn db_response_activity_page_round_trips() {
    let page = ActivityPage::new(sample_rows(), Some("sessions:2:0".to_string()));
    let response = DbResponse::ActivityPage { page: page.clone() };
    let bytes = crate::wire::codec::wire_encode(&response).expect("encode");
    let decoded: DbResponse = crate::wire::codec::wire_decode(&bytes).expect("decode");
    match &decoded {
        DbResponse::ActivityPage { page: decoded_page } => assert_eq!(decoded_page, &page),
        _ => panic!("expected ActivityPage variant"),
    }
}

#[test]
fn cancel_request_wire_shape_and_classification() {
    // Numeric wire round-trip (the named JSON surface is removed); the
    // u64::MAX request id must survive losslessly.
    let op = BatchOp::CancelRequest(RequestExecId(u64::MAX));
    let bytes = crate::wire::codec::wire_encode(&op).expect("encode MessagePack");
    let back: BatchOp = crate::wire::codec::wire_decode(&bytes).expect("decode MessagePack");
    assert_eq!(back, op);
    assert!(op.is_admin());
    assert!(!op.is_write());
    assert_eq!(op.table_ref(), None);
    assert_eq!(op.required_access("main"), None);
    assert_eq!(op.activity_name(), "admin:cancel_request");
}

#[test]
fn cancel_request_rejects_invalid_wire_shapes() {
    for invalid in [
        r#"{"cancel_request":true}"#,
        r#"{"cancel_request":null}"#,
        r#"{"cancel_request":-1}"#,
        r#"{"cancel_request":"42"}"#,
        r#"{"cancel_request":{"request_exec_id":42}}"#,
        r#"{"cancel_request":42,"extra":0}"#,
        r#"{"cancel_request":42,"from":"users"}"#,
        r#"{"cancel_request":42,"cancel_request":43}"#,
    ] {
        assert!(
            serde_json::from_str::<BatchOp>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn cancel_outcomes_round_trip_in_responses() {
    for outcome in [
        CancelOutcome::Cancelled,
        CancelOutcome::AlreadyFinished,
        CancelOutcome::AlreadyCommitting,
        CancelOutcome::NotCancellable,
    ] {
        let response = DbResponse::CancelOutcome { outcome };
        let bytes = crate::wire::codec::wire_encode(&response).expect("encode MessagePack");
        let decoded: DbResponse =
            crate::wire::codec::wire_decode(&bytes).expect("decode MessagePack");
        assert!(matches!(decoded, DbResponse::CancelOutcome { outcome: got } if got == outcome));
    }
}
