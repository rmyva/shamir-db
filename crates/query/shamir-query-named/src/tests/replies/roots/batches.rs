//! The reply to a batch and to the transactions, cursors and rows around it.

use shamir_query_types::batch::{
    BatchResponse, EdgeKind, TransactionInfo, VisibilityPendingReason, VisibilityState,
};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{
    CorruptRecordRef, ExplainPlan, OpSlot, PaginationInfo, PlanType, QueryRecord, QueryResult,
    QueryStats,
};
use shamir_query_types::subscription_wire::{
    SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
};
use shamir_query_types::wire::{CursorId, DbResponse, WireFault, WireFaultCode};
use shamir_query_types::write::DVal;

use super::answers::{id, shared, written};
use crate::tests::cases::{request_of, MAIN_NAMES};
use crate::tests::replies::support::{batch_with, encoded, object, vector, Answer};

/// A result with every member a read can have.
fn full_result() -> QueryResult {
    let fields = [(MAIN_NAMES.field("name"), DVal::String("ann".to_owned()))];
    QueryResult::with_stats(
        vec![QueryRecord::Full(
            DVal::Map(fields.into_iter().collect()),
            Some(id()),
        )],
        QueryStats {
            index_used: Some("by_name".to_owned()),
            records_scanned: 2,
            records_returned: 1,
            execution_time_us: 30,
        },
    )
    .with_pagination(Some(PaginationInfo {
        total_count: Some(9),
        total_pages: Some(5),
        current_page: Some(1),
        page_size: Some(2),
        has_next: true,
        has_prev: false,
    }))
    .set_explain(Some(ExplainPlan {
        plan_type: PlanType::IndexScan,
        index_used: Some("by_name".to_owned()),
        estimated_rows: Some(4),
    }))
    .with_versions(Some(vec![u64::MAX]))
    .with_corrupt_records(vec![CorruptRecordRef {
        table: "users".to_owned(),
        id: id(),
    }])
    .with_receipt(Some(TransactionInfo::committed(3, 6, 7, true)))
}

pub(super) fn batches() -> Vec<Answer> {
    let read = request_of(r#"{"a": {"from": "users"}}"#);
    let two = r#"{
        "op": "execute",
        "query_version": 5,
        "db": "app",
        "batch": {
            "id": "mine",
            "queries": {
                "@first": {"from": "users"},
                "then": {"from": "users", "after": ["first"]},
                "skipped": {"from": "users", "when": {"op": "exists", "field": ["age"]}}
            }
        }
    }"#;
    let response = BatchResponse::default()
        .with_id(0)
        .with_result(OpSlot(0), full_result())
        .with_result(OpSlot(2), QueryResult::skipped())
        .with_execution_plan(vec![vec![OpSlot(0), OpSlot(2)], vec![OpSlot(1)]])
        .with_edge_provenance(
            [(
                OpSlot(1),
                [(OpSlot(0), EdgeKind::Explicit)].into_iter().collect(),
            )]
            .into_iter()
            .collect(),
        )
        .with_execution_time_us(77)
        .with_transaction(Some(
            TransactionInfo::committed(4, 7, 8, false).with_visibility(VisibilityState::Pending {
                visible_through: 7,
                blocking_version: 8,
                reason: VisibilityPendingReason::ReopenRequired,
            }),
        ));
    vec![
        Answer {
            name: "dbresponse-batch-result-members",
            request: read.clone(),
            reply: vector("dbresponse-batch-result-members"),
            expected: object(
                r#"{
                    "kind": "batch",
                    "response": {
                        "id": 1,
                        "results": {
                            "a": {
                                "records": [{"_id": "8C2kCzsB2fJy9MiZos1mS", "id": 1}],
                                "stats": {
                                    "index_used": null,
                                    "records_scanned": 3,
                                    "records_returned": 1,
                                    "execution_time_us": 9
                                },
                                "pagination": {
                                    "total_count": 1,
                                    "has_next": true,
                                    "has_prev": false
                                },
                                "versions": [4],
                                "corrupt_records": [{"table": "t", "id": "8C2kCzsB2fJy9MiZos1mS"}],
                                "op_id": "8C2kCzsB2fJy9MiZos1mS",
                                "ddl_status": {"succeeded": {"completed_at": 100}}
                            }
                        },
                        "execution_plan": [["a"]],
                        "execution_time_us": 12
                    }
                }"#,
            ),
        },
        Answer {
            name: "dbresponse-tx-batch-empty",
            request: r#"{
                "op": "tx_execute",
                "query_version": 5,
                "db": "app",
                "tx_handle": 9,
                "batch": {"id": 0, "queries": {}}
            }"#
            .to_owned(),
            reply: vector("dbresponse-tx-batch-empty"),
            expected: object(
                r#"{
                    "kind": "tx_batch",
                    "response": {
                        "id": 0,
                        "results": {},
                        "execution_plan": [],
                        "execution_time_us": 0
                    }
                }"#,
            ),
        },
        Answer {
            name: "a batch with everything around its results",
            request: two.to_owned(),
            reply: encoded(&DbResponse::Batch { response }),
            expected: object(
                r#"{
                    "kind": "batch",
                    "response": {
                        "id": "mine",
                        "results": {
                            "first": {
                                "receipt": {
                                    "tx_id": 3,
                                    "status": "committed",
                                    "snapshot_version": 6,
                                    "commit_version": 7,
                                    "materialized": true,
                                    "visibility": {"state": "visible"}
                                },
                                "records": [{"_id": "8C2kCzsB2fJy9MiZos1mS", "name": "ann"}],
                                "stats": {
                                    "index_used": "by_name",
                                    "records_scanned": 2,
                                    "records_returned": 1,
                                    "execution_time_us": 30
                                },
                                "pagination": {
                                    "total_count": 9,
                                    "total_pages": 5,
                                    "current_page": 1,
                                    "page_size": 2,
                                    "has_next": true,
                                    "has_prev": false
                                },
                                "explain": {
                                    "plan_type": "IndexScan",
                                    "index_used": "by_name",
                                    "estimated_rows": 4
                                },
                                "versions": [{"$u64": "18446744073709551615"}],
                                "corrupt_records": [
                                    {"table": "users", "id": "8C2kCzsB2fJy9MiZos1mS"}
                                ]
                            },
                            "skipped": {"records": [], "skipped": true}
                        },
                        "execution_plan": [["first", "skipped"], ["then"]],
                        "edge_provenance": {"then": {"first": "explicit"}},
                        "execution_time_us": 77,
                        "transaction": {
                            "tx_id": 4,
                            "status": "committed",
                            "snapshot_version": 7,
                            "commit_version": 8,
                            "materialized": false,
                            "visibility": {
                                "state": "pending",
                                "visible_through": 7,
                                "blocking_version": 8,
                                "reason": "reopen_required"
                            }
                        }
                    }
                }"#,
            ),
        },
    ]
}

/// What a subscription is answered with.
pub(super) fn grants() -> Vec<Answer> {
    let answer = |name, entry: &str, value, expected: &str| Answer {
        name,
        request: request_of(&format!("{{\"a\": {entry}}}")),
        reply: batch_with(QueryResult::with_value(QueryResultValue::Grant(value))),
        expected: object(&format!(
            r#"{{
                "kind": "batch",
                "response": {{
                    "id": 1,
                    "results": {{
                        "a": {{"records": [], "value": {expected}}}
                    }},
                    "execution_plan": [["a"]],
                    "execution_time_us": 5
                }}
            }}"#
        )),
    };
    let subscribe = r#"{"subscribe": [{"table": "users", "events": "all"}]}"#;
    let refusal = WireFault::code(WireFaultCode::AccessDenied);
    vec![
        answer(
            "a subscription",
            subscribe,
            SubscriptionResultValue::Subscribe(SubscribeGrant::granted(1, u64::MAX)),
            r#"{
                "subscriptionGrant": true,
                "sourcesCount": 1,
                "sub": {"$u64": "18446744073709551615"}
            }"#,
        ),
        answer(
            "a subscription with repository lineage",
            subscribe,
            SubscriptionResultValue::Subscribe(
                SubscribeGrant::granted(1, 7).with_identity([0x12; 16], u64::MAX),
            ),
            r#"{
                "subscriptionGrant": true,
                "sourcesCount": 1,
                "sub": 7,
                "lineage_id": "12121212121212121212121212121212",
                "history_epoch": {"$u64": "18446744073709551615"}
            }"#,
        ),
        answer(
            "a subscription that is refused",
            subscribe,
            SubscriptionResultValue::Subscribe(SubscribeGrant::refused(1, refusal)),
            r#"{
                "subscriptionGrant": false,
                "sourcesCount": 1,
                "error": {"code": "access_denied"}
            }"#,
        ),
        answer(
            "the end of a subscription",
            r#"{"unsubscribe": 9}"#,
            SubscriptionResultValue::Unsubscribe(UnsubscribeGrant::new(9)),
            r#"{"unsubscribeGrant": true, "subId": 9}"#,
        ),
    ]
}

/// The rows of a cursor and of a point read stand right in the root.
pub(super) fn rows() -> Vec<Answer> {
    let cursor = r#"{
        "op": "create_cursor",
        "query_version": 5,
        "db": "app",
        "query": {"from": "users"},
        "page_size": 2
    }"#;
    vec![
        Answer {
            name: "cursor-page-root",
            request: cursor.to_owned(),
            reply: vector("cursor-page-root"),
            expected: object(
                r#"{
                    "kind": "cursor_page",
                    "cursor_id": 42,
                    "page": {"records": []},
                    "has_more": false
                }"#,
            ),
        },
        Answer {
            name: "a page with a row",
            request: cursor.to_owned(),
            reply: encoded(&DbResponse::CursorPage {
                cursor_id: CursorId(9),
                page: Box::new(
                    full_result()
                        .with_receipt(None)
                        .with_corrupt_records(Vec::new()),
                ),
                has_more: true,
            }),
            expected: object(
                r#"{
                    "kind": "cursor_page",
                    "cursor_id": 9,
                    "page": {
                        "records": [{"_id": "8C2kCzsB2fJy9MiZos1mS", "name": "ann"}],
                        "stats": {
                            "index_used": "by_name",
                            "records_scanned": 2,
                            "records_returned": 1,
                            "execution_time_us": 30
                        },
                        "pagination": {
                            "total_count": 9,
                            "total_pages": 5,
                            "current_page": 1,
                            "page_size": 2,
                            "has_next": true,
                            "has_prev": false
                        },
                        "explain": {
                            "plan_type": "IndexScan",
                            "index_used": "by_name",
                            "estimated_rows": 4
                        },
                        "versions": [{"$u64": "18446744073709551615"}]
                    },
                    "has_more": true
                }"#,
            ),
        },
        Answer {
            name: "record-root",
            request: r#"{
                "op": "get_record",
                "db": "app",
                "repo": "main",
                "table": "users",
                "key": {"$bin": "AAECAwQFBgcICQoLDA0ODw"}
            }"#
            .to_owned(),
            reply: vector("record-root"),
            expected: object(
                r#"{
                    "kind": "record",
                    "record": {"id": 1}
                }"#,
            ),
        },
    ]
}

pub(super) fn transactions() -> Vec<Answer> {
    vec![
        shared(
            "dbresponse-tx-opened",
            r#"{
                "kind": "tx_opened",
                "tx_handle": 9,
                "snapshot_version": 10,
                "isolation": "snapshot"
            }"#,
        ),
        written(
            "dbresponse-tx-opened-with-timing",
            &DbResponse::TxOpened {
                tx_handle: 9,
                snapshot_version: 10,
                isolation: "snapshot".to_owned(),
                idle_timeout_secs: Some(30),
                lifetime_secs: Some(300),
            },
            r#"{
                "kind": "tx_opened",
                "tx_handle": 9,
                "snapshot_version": 10,
                "isolation": "snapshot",
                "idle_timeout_secs": 30,
                "lifetime_secs": 300
            }"#,
        ),
        shared(
            "dbresponse-tx-rolled-back",
            r#"{
                "kind": "tx_rolled_back",
                "tx_handle": 9
            }"#,
        ),
        shared(
            "dbresponse-tx-committed",
            r#"{
                "kind": "tx_committed",
                "transaction": {
                    "tx_id": 1,
                    "status": "committed",
                    "snapshot_version": 41,
                    "commit_version": 42,
                    "materialized": true,
                    "visibility": {"state": "visible"}
                }
            }"#,
        ),
        written(
            "a transaction whose outcome is unknown",
            &DbResponse::TxCommitted {
                transaction: TransactionInfo::indeterminate(2, 3, 4),
            },
            r#"{
                "kind": "error",
                "code": "wal_outcome_unknown",
                "message": "WAL outcome unknown",
                "outcome": "unknown",
                "retryable": false,
                "fault": {"code": "wal_outcome_unknown"},
                "transaction": {
                    "tx_id": 2,
                    "status": "indeterminate",
                    "error": "wal_outcome_unknown",
                    "snapshot_version": 3,
                    "commit_version": 4
                }
            }"#,
        ),
        Answer {
            name: "a transaction that was aborted",
            request: r#"{
                "op": "tx_commit",
                "query_version": 5,
                "db": "app",
                "tx_handle": 2
            }"#
            .to_owned(),
            reply: encoded(&DbResponse::TxCommitted {
                transaction: TransactionInfo::aborted(
                    2,
                    WireFault::code(WireFaultCode::TxConflict),
                ),
            }),
            expected: object(
                r#"{
                    "kind": "error",
                    "code": "tx_conflict",
                    "message": "Transaction conflict",
                    "outcome": "not_applied",
                    "retryable": false,
                    "fault": {"code": "tx_conflict"},
                    "transaction": {
                        "tx_id": 2,
                        "status": "aborted",
                        "reason": "tx_conflict",
                        "abort_code": 15
                    }
                }"#,
            ),
        },
        written(
            "a version that is not visible yet",
            &DbResponse::VisibilityObserved {
                version: 8,
                visibility: VisibilityState::Pending {
                    visible_through: 7,
                    blocking_version: 8,
                    reason: VisibilityPendingReason::Timeout,
                },
            },
            r#"{
                "kind": "visibility_observed",
                "version": 8,
                "visibility": {
                    "state": "pending",
                    "visible_through": 7,
                    "blocking_version": 8,
                    "reason": "timeout"
                }
            }"#,
        ),
    ]
}
