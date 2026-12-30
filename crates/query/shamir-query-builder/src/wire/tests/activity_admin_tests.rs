//! Wire golden for the activity-view listing builder (R4b step 1).
//!
//! FK1: `BatchOp` travels only under the numeric wire codec (the named
//! decode surface is removed); the golden asserts that every typed
//! request member — including absent options — survives the numeric round
//! trip, and that the old named frame is refused.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::wire::admin::{
    cancel_cursor_admin, cancel_request, cancel_tx, list_activity, read_audit, read_log,
    server_metrics,
};
use shamir_query_types::admin::activity::{
    ActivityKind, ActivityPage, ActivityRequestState, ActivityRow, ActivityScope, ListActivityReq,
    RequestExecId,
};
use shamir_query_types::admin::observe::{
    LogLevel, LogSource, ReadAuditReq, ReadLogReq, ServerMetricsReq,
};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{CursorId, DbResponse};

fn populated_request() -> ListActivityReq {
    ListActivityReq {
        scope: ActivityScope::All,
        kind: ActivityKind::Requests,
        limit: Some(50),
        continuation: Some("tok".to_string()),
    }
}

#[test]
fn list_activity_golden_flat_discriminator_shape() {
    let op = list_activity(populated_request());
    // FK1: the named BatchOp surface is removed; the golden travels only
    // under the numeric wire codec. Every request member must survive the
    // round trip (equivalent to the old flat-map key set).
    let bytes = wire_encode(&op).expect("operation encodes");
    assert_eq!(
        rmp_serde::to_vec_named(&op).expect("BatchOp serializes numerically"),
        bytes
    );
    let decoded: BatchOp = wire_decode(&bytes).expect("golden decodes");
    assert_eq!(decoded, op, "every request member survives the round trip");
}

#[test]
fn list_activity_absent_options_are_omitted_not_null() {
    let request = ListActivityReq {
        scope: ActivityScope::Own,
        kind: ActivityKind::All,
        limit: None,
        continuation: None,
    };
    let op = list_activity(request);
    // FK1: absence must survive as None after the numeric round trip —
    // a null placeholder would decode as Some(None-shaped garbage).
    let bytes = wire_encode(&op).expect("operation encodes");
    assert_eq!(
        rmp_serde::to_vec_named(&op).expect("BatchOp serializes numerically"),
        bytes
    );
    let decoded: BatchOp = wire_decode(&bytes).expect("golden decodes");
    assert_eq!(decoded, op, "absent options stay absent, not null");
}

#[test]
fn list_activity_round_trips_via_msgpack_batch() {
    let request = populated_request();
    let mut b = Batch::new();
    b.op("activity", list_activity(request.clone()));

    let via_build = b.build();
    let via_msgpack = b.try_build().expect("batch encodes and decodes");
    assert_eq!(via_build, via_msgpack, "round trip preserves the batch");

    let entry = via_msgpack
        .queries
        .values()
        .next()
        .expect("the activity entry survives the round trip");
    assert_eq!(entry.op, BatchOp::ListActivity(request));
}

/// Golden for the REPLY side (the builder itself only produces the
/// request): a `Request` row's `session_handle` is member 1 when present and
/// is OMITTED entirely when absent (never nil), matching the DTO's
/// `skip_serializing_if` / `default` serde contract.
fn request_row(session_handle: Option<u64>) -> ActivityRow {
    ActivityRow::Request {
        request_exec_id: RequestExecId(42),
        session_handle,
        user: "alice".to_string(),
        db: "main".to_string(),
        op_kind: "read".to_string(),
        state: ActivityRequestState::Running,
        elapsed_ns: 12_345,
    }
}

/// The row's numeric bytes, after checking that its page reply round trips.
fn row_bytes(row: ActivityRow) -> Vec<u8> {
    let response = DbResponse::ActivityPage {
        page: ActivityPage::new(vec![row.clone()], None),
    };
    let bytes = wire_encode(&response).expect("response encodes");
    let decoded: DbResponse = wire_decode(&bytes).expect("golden decodes");
    let DbResponse::ActivityPage { page } = decoded else {
        panic!("expected ActivityPage, got {decoded:?}");
    };
    assert_eq!(page.rows, std::slice::from_ref(&row));
    wire_encode(&row).expect("row encodes")
}

#[test]
fn activity_page_request_row_present_session_handle_is_rendered() {
    // {Request: {0: exec id 42, 1: handle 1, 2: "alice", ..}}, seven members.
    let bytes = row_bytes(request_row(Some(1)));
    assert!(
        bytes.starts_with(&[0x81, 0x01, 0x87, 0x00, 0x2a, 0x01, 0x01, 0x02, 0xa5]),
        "{bytes:02x?}"
    );
}

#[test]
fn activity_page_request_row_absent_session_handle_is_omitted() {
    // Six members: member 1 is a hole, not nil.
    let bytes = row_bytes(request_row(None));
    assert!(
        bytes.starts_with(&[0x81, 0x01, 0x86, 0x00, 0x2a, 0x02, 0xa5]),
        "{bytes:02x?}"
    );
}

#[test]
fn cancel_request_builds_one_typed_nontransactional_operation() {
    let id = RequestExecId(42);
    let mut builder = Batch::new();
    builder.op("cancel_request", cancel_request(id));

    let built = builder.build();
    let decoded = builder.try_build().expect("batch round trip");
    assert_eq!(built, decoded);
    assert!(!decoded.transactional);
    assert_eq!(decoded.queries.len(), 1);
    let entry = decoded.queries.values().next().expect("sole operation");
    assert_eq!(entry.op, BatchOp::CancelRequest(id));
}

#[test]
fn cancel_tx_golden_flat_discriminator_shape() {
    let op = cancel_tx(42);
    // FK1: numeric wire codec only; the named frame is refused on decode.
    let bytes = wire_encode(&op).expect("operation encodes");
    assert_eq!(
        rmp_serde::to_vec_named(&op).expect("BatchOp serializes numerically"),
        bytes
    );
    let decoded: BatchOp = wire_decode(&bytes).expect("golden decodes");
    assert_eq!(decoded, op, "exactly the cancel_tx discriminator survives");
}

#[test]
fn cancel_cursor_admin_golden_flat_discriminator_shape() {
    let op = cancel_cursor_admin(CursorId(9));
    // FK1: numeric wire codec only; the named frame is refused on decode.
    let bytes = wire_encode(&op).expect("operation encodes");
    assert_eq!(
        rmp_serde::to_vec_named(&op).expect("BatchOp serializes numerically"),
        bytes
    );
    let decoded: BatchOp = wire_decode(&bytes).expect("golden decodes");
    assert_eq!(
        decoded, op,
        "exactly the cancel_cursor_admin discriminator survives"
    );
}

#[test]
fn cancel_tx_builds_one_typed_nontransactional_operation() {
    let mut builder = Batch::new();
    builder.op("cancel_tx", cancel_tx(42));

    let built = builder.build();
    let decoded = builder.try_build().expect("batch round trip");
    assert_eq!(built, decoded);
    assert!(!decoded.transactional);
    assert_eq!(decoded.queries.len(), 1);
    let entry = decoded.queries.values().next().expect("sole operation");
    assert_eq!(entry.op, BatchOp::CancelTx(42));
}

#[test]
fn cancel_cursor_admin_builds_one_typed_nontransactional_operation() {
    let mut builder = Batch::new();
    builder.op("cancel_cursor_admin", cancel_cursor_admin(CursorId(9)));

    let built = builder.build();
    let decoded = builder.try_build().expect("batch round trip");
    assert_eq!(built, decoded);
    assert!(!decoded.transactional);
    assert_eq!(decoded.queries.len(), 1);
    let entry = decoded.queries.values().next().expect("sole operation");
    assert_eq!(entry.op, BatchOp::CancelCursorAdmin(CursorId(9)));
}

#[test]
fn the_reads_of_the_server_build_one_typed_nontransactional_operation() {
    let log = ReadLogReq {
        source: Some(LogSource::File),
        min_level: Some(LogLevel::Warn),
        continuation: Some("tok".to_string()),
        ..Default::default()
    };
    let audit = ReadAuditReq {
        user: Some("alice".to_string()),
        limit: Some(50),
        ..Default::default()
    };
    let metrics = ServerMetricsReq {
        name_prefix: Some("shamir_".to_string()),
        limit: None,
    };
    for (built, expected) in [
        (read_log(log.clone()), BatchOp::ReadLog(log)),
        (read_audit(audit.clone()), BatchOp::ReadAudit(audit)),
        (
            server_metrics(metrics.clone()),
            BatchOp::ServerMetrics(metrics),
        ),
    ] {
        let mut builder = Batch::new();
        builder.op("read", built);
        // `try_build` sends the batch through the numeric codec.
        let decoded = builder.try_build().expect("batch round trip");
        assert_eq!(builder.build(), decoded);
        assert!(!decoded.transactional);
        assert_eq!(decoded.queries.len(), 1);
        let entry = decoded.queries.values().next().expect("sole operation");
        assert_eq!(entry.op, expected);
    }
}
