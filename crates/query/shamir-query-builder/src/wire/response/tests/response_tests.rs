use super::super::batch_response_ext::{codec_setup_count, reset_codec_setup_count};
use serde::Deserialize;
use shamir_collections::TMap;
use shamir_query_types::batch::{BatchResponse, TransactionInfo};
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult};
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_query_types::write::InsertedRecord;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use std::rc::Rc;

use shamir_query_types::read::{FieldId, ReadQuery};

use crate::batch::Batch;
use crate::batch::Handle;
use crate::dict::{DictError, FieldResolver};
use crate::query::Query;
use crate::response::{BatchResponseExt, ResponseError};
use crate::wire::WireError;

// ── dictionary scope ────────────────────────────────────────────────

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// Fresh query builder bound to the test dictionary scope, built into the
/// wire-ready `ReadQuery` (FK1: `Batch::query` takes `Into<ReadQuery>`).
fn q(table: &str) -> ReadQuery {
    Query::from(table).with_scope(scope()).build().unwrap()
}

// ============================================================================
// Helpers: build test fixtures using QueryValue directly
// ============================================================================

/// Build a `QueryRecord::Direct` from a `QueryValue` map.
fn record(v: QueryValue) -> QueryRecord {
    QueryRecord::from(v)
}

/// Build a `QueryResult` from a vec of `QueryRecord`s.
fn qresult(records: Vec<QueryRecord>) -> QueryResult {
    QueryResult::records_only(records)
}

/// Build a minimal `BatchResponse` with the given results map.
///
/// Results are keyed by numeric [`OpSlot`] (FK1 row 7: aliases never travel
/// on the wire); lookups go through typed [`Handle`]s.
fn batch_resp(
    results: TMap<OpSlot, QueryResult>,
    execution_plan: Vec<Vec<OpSlot>>,
    transaction: Option<TransactionInfo>,
) -> BatchResponse {
    BatchResponse::default()
        .with_id(1)
        .with_results(results)
        .with_execution_plan(execution_plan)
        .with_execution_time_us(0)
        .with_transaction(transaction)
        .with_interner_delta(TMap::default())
        .with_edge_provenance(TMap::default())
}

/// Build a `TMap<OpSlot, QueryResult>` from `(slot, records)` pairs.
fn results_map(
    entries: impl IntoIterator<Item = (u64, Vec<QueryRecord>)>,
) -> TMap<OpSlot, QueryResult> {
    let mut results = TMap::default();
    for (slot, records) in entries {
        results.insert(OpSlot(slot), qresult(records));
    }
    results
}

/// A small test struct for typed deserialization.
#[derive(Debug, PartialEq, Deserialize)]
struct User {
    id: u64,
    name: String,
}

// ============================================================================
// result / rows — present and absent
// ============================================================================

#[test]
fn result_returns_query_result_when_present() {
    let results = results_map([(0, vec![record(mpack!({"id": 1, "name": "Alice"}))])]);
    let resp = batch_resp(results, vec![vec![OpSlot(0)]], None);

    let h = Handle::for_slot("users", 0);
    let qr = resp.result(&h);
    assert!(qr.is_some());
    assert_eq!(qr.unwrap().records.len(), 1);
}

#[test]
fn result_returns_none_when_absent() {
    let resp = batch_resp(TMap::default(), vec![], None);

    assert!(resp.result(&Handle::for_slot("missing", 9)).is_none());
}

#[test]
fn rows_returns_records_when_present() {
    let results = results_map([(
        0,
        vec![
            record(mpack!({"id": 1, "name": "Alice"})),
            record(mpack!({"id": 2, "name": "Bob"})),
        ],
    )]);
    let resp = batch_resp(results, vec![vec![OpSlot(0)]], None);

    let h = Handle::for_slot("users", 0);
    let rows = resp.rows(&h);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].get_value_owned("name"),
        Some(QueryValue::Str("Alice".to_owned()))
    );
}

#[test]
fn rows_returns_empty_slice_when_absent() {
    let resp = batch_resp(TMap::default(), vec![], None);

    let rows = resp.rows(&Handle::for_slot("nope", 7));
    assert!(rows.is_empty());
}

// ============================================================================
// rows_as — typed deserialization
// ============================================================================

#[test]
fn rows_as_deserializes_all_records() {
    let results = results_map([(
        0,
        vec![
            record(mpack!({"id": 1, "name": "Alice"})),
            record(mpack!({"id": 2, "name": "Bob"})),
        ],
    )]);
    let resp = batch_resp(results, vec![vec![OpSlot(0)]], None);

    let users: Vec<User> = resp.rows_as(&Handle::for_slot("users", 0)).unwrap();
    assert_eq!(users.len(), 2);
    assert_eq!(
        users[0],
        User {
            id: 1,
            name: "Alice".into()
        }
    );
    assert_eq!(
        users[1],
        User {
            id: 2,
            name: "Bob".into()
        }
    );
}

#[test]
fn row_as_deserialize_failure_reports_decode_phase() {
    let results = results_map([(0, vec![record(mpack!({"id": "not_a_number", "name": "X"}))])]);
    let resp = batch_resp(results, vec![], None);

    let err = resp
        .row_as::<User>(&Handle::for_slot("bad", 0), 0)
        .unwrap_err();
    match err {
        ResponseError::Deserialize {
            ref alias,
            ref source,
        } => {
            assert_eq!(alias, "op slot 0");
            assert!(matches!(source, WireError::Decode(_)));
        }
        other => panic!("expected Deserialize, got: {other}"),
    }
}

#[test]
fn rows_as_non_map_record_reports_decode_failure() {
    let results = results_map([(0, vec![record(QueryValue::Int(2))])]);
    let resp = batch_resp(results, vec![], None);

    let err = resp
        .rows_as::<User>(&Handle::for_slot("users", 0))
        .unwrap_err();
    match err {
        ResponseError::Deserialize {
            ref alias,
            ref source,
        } => {
            assert_eq!(alias, "op slot 0");
            assert!(matches!(source, WireError::Decode(_)));
        }
        other => panic!("expected Deserialize, got: {other}"),
    }
}

#[test]
fn rows_as_missing_slot_returns_error() {
    let resp = batch_resp(TMap::default(), vec![], None);

    let err = resp
        .rows_as::<User>(&Handle::for_slot("absent", 9))
        .unwrap_err();
    assert!(
        matches!(err, ResponseError::MissingAlias(ref a) if a == "op slot 9"),
        "expected MissingAlias, got: {err}"
    );
}

#[test]
fn rows_as_deserialize_failure() {
    // "id" is a string here — should fail to deserialize into `User.id: u64`.
    let results = results_map([(1, vec![record(mpack!({"id": "not_a_number", "name": "X"}))])]);
    let resp = batch_resp(results, vec![], None);

    let err = resp
        .rows_as::<User>(&Handle::for_slot("bad", 1))
        .unwrap_err();
    assert!(
        matches!(err, ResponseError::Deserialize { ref alias, .. } if alias == "op slot 1"),
        "expected Deserialize, got: {err}"
    );
}

#[test]
fn rv_query_builder_028443e5_rows_as_sets_up_codec_once_for_many_rows() {
    reset_codec_setup_count();
    let records = (0..3)
        .map(|_id| record(mpack!({"id": 1, "name": "Ada"})))
        .collect();
    let results = results_map([(0, records)]);
    let response = batch_resp(results, vec![], None);
    let users: Vec<User> = response.rows_as(&Handle::for_slot("users", 0)).unwrap();
    assert_eq!(users.len(), 3);
    assert_eq!(codec_setup_count(), 1);
}

#[test]
fn rv_query_builder_028443e5_rows_as_preserves_inserted_projection() {
    let row = InsertedRecord {
        id: None,
        fields: mpack!({
            "id": 7,
            "name": "Ada"
        }),
    };
    let results = results_map([(0, vec![QueryRecord::Inserted(row)])]);
    let response = batch_resp(results, vec![], None);
    let users: Vec<User> = response.rows_as(&Handle::for_slot("users", 0)).unwrap();
    assert_eq!(
        users,
        vec![User {
            id: 7,
            name: "Ada".into(),
        }]
    );
}

#[test]
fn row_as_valid_index() {
    let results = results_map([(0, vec![record(mpack!({"id": 10, "name": "Zara"}))])]);
    let resp = batch_resp(results, vec![], None);

    let user: User = resp.row_as(&Handle::for_slot("users", 0), 0).unwrap();
    assert_eq!(
        user,
        User {
            id: 10,
            name: "Zara".into()
        }
    );
}

#[test]
fn row_as_out_of_range() {
    let results = results_map([(0, vec![record(mpack!({"id": 1, "name": "A"}))])]);
    let resp = batch_resp(results, vec![], None);

    let err = resp
        .row_as::<User>(&Handle::for_slot("users", 0), 5)
        .unwrap_err();
    match err {
        ResponseError::RowOutOfRange {
            ref alias,
            index,
            len,
        } => {
            assert_eq!(alias, "op slot 0");
            assert_eq!(index, 5);
            assert_eq!(len, 1);
        }
        other => panic!("expected RowOutOfRange, got: {other}"),
    }
}

#[test]
fn row_as_missing_slot() {
    let resp = batch_resp(TMap::default(), vec![], None);

    let err = resp
        .row_as::<User>(&Handle::for_slot("gone", 8), 0)
        .unwrap_err();
    assert!(matches!(err, ResponseError::MissingAlias(ref a) if a == "op slot 8"));
}

// ============================================================================
// Handle-keyed methods: get / get_rows / get_as
// ============================================================================

#[test]
fn get_via_handle() {
    let mut b = Batch::new();
    let h = b.query("users", q("users"));

    let results = results_map([(0, vec![record(mpack!({"id": 1, "name": "Alice"}))])]);
    let resp = batch_resp(results, vec![vec![OpSlot(0)]], None);

    let qr: &QueryResult = resp.get(&h).expect("handle lookup should succeed");
    assert_eq!(qr.records.len(), 1);
}

#[test]
fn get_rows_via_handle() {
    let mut b = Batch::new();
    let h = b.query("orders", q("orders"));

    let results = results_map([(
        0,
        vec![
            record(mpack!({"total": 100})),
            record(mpack!({"total": 200})),
        ],
    )]);
    let resp = batch_resp(results, vec![], None);

    let rows = resp.get_rows(&h);
    assert_eq!(rows.len(), 2);
}

#[test]
fn get_as_via_handle() {
    let mut b = Batch::new();
    let h = b.query("users", q("users"));

    let results = results_map([(0, vec![record(mpack!({"id": 5, "name": "Eve"}))])]);
    let resp = batch_resp(results, vec![], None);

    let users: Vec<User> = resp.get_as(&h).unwrap();
    assert_eq!(users.len(), 1);
    assert_eq!(
        users[0],
        User {
            id: 5,
            name: "Eve".into()
        }
    );
}

#[test]
fn get_via_handle_absent() {
    let mut b = Batch::new();
    let h = b.query("missing", q("missing"));

    let resp = batch_resp(TMap::default(), vec![], None);

    assert!(resp.get(&h).is_none());
    assert!(resp.get_rows(&h).is_empty());
    assert!(matches!(
        resp.get_as::<User>(&h).unwrap_err(),
        ResponseError::MissingAlias(_)
    ));
}

// ============================================================================
// is_committed / abort_fault / transaction
// ============================================================================

#[test]
fn is_committed_true_when_no_transaction() {
    let resp = batch_resp(TMap::default(), vec![], None);

    assert!(resp.is_committed());
    assert!(resp.transaction().is_none());
    assert!(resp.abort_fault().is_none());
}

#[test]
fn is_committed_true_when_tx_committed() {
    let tx = TransactionInfo {
        tx_id: 42,
        status: shamir_query_types::batch::TransactionStatus::Committed,
        snapshot_version: Some(100),
        commit_version: Some(101),
        visibility: Some(shamir_query_types::batch::VisibilityState::Visible),
        reason: None,
        abort_code: None,
        error: None,
        materialized: true,
    };
    let resp = batch_resp(TMap::default(), vec![], Some(tx));

    assert!(resp.is_committed());
    let tx: &TransactionInfo = resp.transaction().unwrap();
    assert_eq!(tx.tx_id, 42);
    assert!(tx.is_committed());
    assert!(resp.abort_fault().is_none());
}

#[test]
fn is_committed_false_when_tx_aborted() {
    let tx = TransactionInfo {
        tx_id: 7,
        status: shamir_query_types::batch::TransactionStatus::Aborted,
        snapshot_version: None,
        commit_version: None,
        visibility: None,
        reason: Some(WireFault::code(WireFaultCode::Validation)),
        abort_code: None,
        error: None,
        materialized: true,
    };
    let resp = batch_resp(TMap::default(), vec![], Some(tx));

    assert!(!resp.is_committed());
    assert_eq!(
        resp.abort_fault(),
        Some(&WireFault::code(WireFaultCode::Validation))
    );
}

// ============================================================================
// execution_plan passthrough
// ============================================================================

#[test]
fn execution_plan_passthrough() {
    let plan = vec![vec![OpSlot(0), OpSlot(1)], vec![OpSlot(2)], vec![OpSlot(3)]];
    let resp = batch_resp(TMap::default(), plan, None);

    let plan = resp.execution_plan();
    assert_eq!(plan.len(), 3);
    assert_eq!(plan[0], vec![OpSlot(0), OpSlot(1)]);
    assert_eq!(plan[1], vec![OpSlot(2)]);
    assert_eq!(plan[2], vec![OpSlot(3)]);
}

// ============================================================================
// ResponseError Display
// ============================================================================

#[test]
fn response_error_display() {
    let e1 = ResponseError::MissingAlias("foo".into());
    assert!(e1.to_string().contains("foo"));

    let e2 = ResponseError::RowOutOfRange {
        alias: "bar".into(),
        index: 5,
        len: 2,
    };
    let msg = e2.to_string();
    assert!(msg.contains("bar"));
    assert!(msg.contains("5"));
    assert!(msg.contains("2"));
}

#[test]
fn response_error_is_std_error() {
    fn assert_error<E: std::error::Error>() {}
    assert_error::<ResponseError>();
}
