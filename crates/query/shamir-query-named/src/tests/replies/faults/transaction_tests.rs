//! Transactions that were not committed. The server answers them with the reply
//! of a success, whose status says otherwise; here they are an `error`.

use shamir_query_types::batch::{BatchResponse, TransactionInfo, VisibilityState};
use shamir_query_types::read::{IdPath, OpSlot, QueryResult};
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

use crate::tests::cases::MAIN_NAMES;
use crate::tests::replies::support::{encoded, named, object, plan_of};
use crate::{render, Ids, Outcome};

fn transactional(queries: &str) -> String {
    format!(
        r#"{{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {{"id": 1, "transactional": true, "queries": {queries}}}
        }}"#
    )
}

fn insert() -> String {
    transactional(
        r#"{
            "a": {"insert_into": "users", "values": [{"name": "ann"}]}
        }"#,
    )
}

const COMMIT: &str = r#"{
    "op": "tx_commit",
    "query_version": 5,
    "db": "app",
    "tx_handle": 9
}"#;

/// What a transactional batch is answered with when it is rolled back: nothing
/// but the transaction.
fn empty(transaction: TransactionInfo) -> Vec<u8> {
    let response = BatchResponse::default()
        .with_id(1)
        .with_execution_time_us(5)
        .with_transaction(Some(transaction));
    encoded(&DbResponse::Batch { response })
}

fn committed(transaction: TransactionInfo) -> Vec<u8> {
    encoded(&DbResponse::TxCommitted { transaction })
}

#[track_caller]
fn check(request: &str, reply: &[u8], outcome: Outcome, expected: &str) {
    let named = named(request, reply).unwrap();
    assert_eq!(named, object(expected), "{named:#}");
    let rendered = render(&plan_of(request), reply, &Ids::new(), 0);
    assert_eq!(rendered.outcome, outcome);
}

/// The whole fault is told, its limit too.
#[test]
fn a_batch_that_was_rolled_back() {
    let fault = WireFault {
        numeric_limit: Some(64),
        ..WireFault::code(WireFaultCode::NestingTooDeep)
    };
    check(
        &insert(),
        &empty(TransactionInfo::aborted(2, fault)),
        Outcome::NotApplied,
        r#"{
            "kind": "error",
            "code": "nesting_too_deep",
            "message": "The request is nested past a server limit; simplify it (limit 64)",
            "outcome": "not_applied",
            "retryable": false,
            "fault": {"code": "nesting_too_deep", "numeric_limit": 64},
            "transaction": {
                "tx_id": 2,
                "status": "aborted",
                "reason": "nesting_too_deep",
                "abort_code": 85
            }
        }"#,
    );
}

#[test]
fn a_batch_that_was_rolled_back_for_a_field() {
    let fault = WireFault {
        repo: Some(0),
        path: IdPath::new(vec![MAIN_NAMES.field("age")]),
        row_index: Some(3),
        ..WireFault::code(WireFaultCode::TypeMismatch)
    };
    check(
        &insert(),
        &empty(TransactionInfo::aborted(2, fault)),
        Outcome::NotApplied,
        r#"{
            "kind": "error",
            "code": "type_mismatch",
            "message": "Field type mismatch",
            "outcome": "not_applied",
            "retryable": false,
            "details": [{"code": "type_mismatch", "repo": "main", "path": ["age"]}],
            "fault": {
                "code": "type_mismatch",
                "repo": "main",
                "path": ["age"],
                "row_index": 3
            },
            "transaction": {
                "tx_id": 2,
                "status": "aborted",
                "reason": "type_mismatch",
                "abort_code": 87
            }
        }"#,
    );
}

/// The administrative write in it is not undone.
#[test]
fn a_batch_that_was_rolled_back_in_part() {
    let request = transactional(
        r#"{
            "a": {"create_table": "notes"},
            "b": {"insert_into": "users", "values": [{"name": "ann"}]}
        }"#,
    );
    let conflict = WireFault::code(WireFaultCode::TxConflict);
    let reply = empty(TransactionInfo::aborted(2, conflict));
    let named = named(&request, &reply).unwrap();
    assert_eq!(named["kind"], "error", "{named:#}");
    assert_eq!(named["outcome"], "unknown", "{named:#}");
    assert_eq!(named["retryable"], false, "{named:#}");
}

#[test]
fn a_batch_whose_commit_may_have_happened() {
    let named = named(&insert(), &empty(TransactionInfo::indeterminate(2, 3, 4))).unwrap();
    assert_eq!(named["kind"], "error", "{named:#}");
    assert_eq!(named["code"], "wal_outcome_unknown", "{named:#}");
    assert_eq!(named["outcome"], "unknown", "{named:#}");
    assert_eq!(named["transaction"]["commit_version"], 4, "{named:#}");
}

/// The server may leave out the reason, and then the code as well.
#[test]
fn an_abort_without_its_reason() {
    for (abort_code, code) in [
        (Some(16), "version_conflict"),
        (None, "transaction_aborted"),
    ] {
        let mut transaction =
            TransactionInfo::aborted(2, WireFault::code(WireFaultCode::VersionConflict));
        transaction.reason = None;
        transaction.abort_code = abort_code;
        let named = named(COMMIT, &committed(transaction)).unwrap();
        assert_eq!(named["code"], code, "{named:#}");
        assert_eq!(named["fault"]["code"], code, "{named:#}");
        assert_eq!(named["outcome"], "not_applied", "{named:#}");
    }
}

#[test]
fn an_aborted_transaction_with_an_unknown_fault_is_not_applied() {
    let mut transaction = TransactionInfo::aborted(2, WireFault::code(WireFaultCode::TxConflict));
    transaction.reason = None;
    transaction.abort_code = Some(65535);
    let transaction_error = named(COMMIT, &committed(transaction)).unwrap();
    let unknown_code = transaction_error["code"] == "unknown_fault(65535)";
    assert!(unknown_code);
    assert_eq!(
        transaction_error["message"],
        "Unknown server fault; the request outcome is not stated"
    );
    let is_not_applied = transaction_error["outcome"] == "not_applied";
    assert!(is_not_applied);
    assert_eq!(transaction_error["retryable"], false);
}

/// end, and the transaction is over.
#[test]
fn what_can_be_sent_again_after_a_conflict() {
    let conflict = TransactionInfo::aborted(2, WireFault::code(WireFaultCode::TxConflict));
    for (request, reply, retryable) in [
        (insert(), empty(conflict.clone()), true),
        (COMMIT.to_owned(), committed(conflict), false),
    ] {
        let named = named(&request, &reply).unwrap();
        assert_eq!(named["outcome"], "not_applied", "{named:#}");
        assert_eq!(named["retryable"], retryable, "{named:#}");
    }
}

/// A warning is no failure: the transaction is committed.
#[test]
fn a_commit_with_a_warning() {
    let info = TransactionInfo::committed_with_error(
        2,
        3,
        4,
        false,
        WireFault::code(WireFaultCode::WalDurability),
    )
    .with_visibility(VisibilityState::Visible);
    let transaction = r#"{
        "tx_id": 2,
        "status": "committed",
        "error": "wal_durability",
        "fault": {"code": "wal_durability"},
        "snapshot_version": 3,
        "commit_version": 4,
        "materialized": false,
        "visibility": {"state": "visible"}
    }"#;
    check(
        COMMIT,
        &committed(info.clone()),
        Outcome::Applied,
        &format!(r#"{{"kind": "tx_committed", "transaction": {transaction}}}"#),
    );

    // The same in the receipt of one operation.
    let response = BatchResponse::default()
        .with_id(1)
        .with_result(OpSlot(0), QueryResult::default().with_receipt(Some(info)));
    let reply = encoded(&DbResponse::Batch { response });
    let named = named(&insert(), &reply).unwrap();
    assert_eq!(named["kind"], "batch", "{named:#}");
    let receipt = &named["response"]["results"]["a"]["receipt"];
    assert_eq!(*receipt, object(transaction), "{named:#}");
}
