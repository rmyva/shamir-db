//! What the server tells about itself.

use std::num::NonZeroU64;

use shamir_query_types::admin::{
    ActivityPage, ActivityRequestState, ActivityRow, ActivityTxState, RequestExecId,
};
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_query_types::wire::{
    DbResponse, OperatorStatus, StatusReplication, StatusRepository, StatusRole,
    StatusStampOutcome, StatusWal, WireFault, WireFaultCode,
};
use shamir_query_types::{DurabilityOverride, ReplicationServe, RetentionOverflow, WalCommitTier};

use super::answers::{id, shared, written};
use crate::tests::replies::support::Answer;

pub(super) fn states() -> Vec<Answer> {
    let status = |kind: DdlOpKind, state: DdlOpState| DbResponse::DdlOpStatus {
        status: Some(DdlOpStatus {
            op_id: id(),
            kind,
            state,
        }),
    };
    let durability = DurabilityOverride {
        wal_commit: Some(WalCommitTier::Synced),
        wal_retention_max_bytes: NonZeroU64::new(4096),
        on_wal_retention_exceeded: Some(RetentionOverflow::DeclareGap),
        replication_serve: Some(ReplicationServe::Durable),
        changelog_retention_max_age_secs: NonZeroU64::new(60),
        changelog_retention_max_bytes: NonZeroU64::new(u64::MAX),
    };
    vec![
        shared(
            "dbresponse-ddl-op-status-none",
            r#"{
                "kind": "ddl_op_status",
                "status": null
            }"#,
        ),
        shared(
            "dbresponse-ddl-op-status-some",
            r#"{
                "kind": "ddl_op_status",
                "status": {
                    "op_id": "8DfbjXLth7APvt3qQPgtf",
                    "kind": "other",
                    "state": "in_progress"
                }
            }"#,
        ),
        written(
            "an index that was created",
            &status(
                DdlOpKind::CreateHashIndex {
                    index_name: "by_age".to_owned(),
                    table_name: "users".to_owned(),
                },
                DdlOpState::SucceededViaCrashRecovery {
                    completed_at_restart: 12,
                },
            ),
            r#"{
                "kind": "ddl_op_status",
                "status": {
                    "op_id": "8C2kCzsB2fJy9MiZos1mS",
                    "kind": {"create_hash_index": {"index_name": "by_age", "table_name": "users"}},
                    "state": {"succeeded_via_crash_recovery": {"completed_at_restart": 12}}
                }
            }"#,
        ),
        written(
            "an index that could not be renamed",
            &status(
                DdlOpKind::RenameIndex2 {
                    old_name: "a".to_owned(),
                    new_name: "b".to_owned(),
                },
                DdlOpState::Failed {
                    fault: WireFault::code(WireFaultCode::RenameIndexFailed),
                },
            ),
            r#"{
                "kind": "ddl_op_status",
                "status": {
                    "op_id": "8C2kCzsB2fJy9MiZos1mS",
                    "kind": {"rename_index2": {"old_name": "a", "new_name": "b"}},
                    "state": {"failed": {"fault": {"code": "rename_index_failed"}}}
                }
            }"#,
        ),
        shared(
            "dbresponse-status-sample",
            r#"{
                "kind": "status",
                "status": {
                    "server_version": "0.0.0-test",
                    "format_epoch": 1,
                    "stamp_outcome": "unchanged",
                    "uptime_ms": 42,
                    "role": "follower",
                    "node_id": "node-a",
                    "replication": [
                        {
                            "db": "db0",
                            "repo": "main",
                            "gap_versions_merged": 0,
                            "age": null,
                            "receipt_age_ns": 7
                        }
                    ],
                    "repositories": [
                        {
                            "db": "db0",
                            "repo": "main",
                            "effective": {},
                            "stored": null,
                            "wal": {
                                "backend_mem": false,
                                "watermark_w": 10,
                                "recoverable_through": 9,
                                "pending_versions": 1,
                                "first_pending_version": 10,
                                "first_pending_age_ns": 3,
                                "sync_now_calls": 2,
                                "sync_rounds": 2,
                                "sync_coalesced": 0,
                                "sync_errors": 0,
                                "sync_duration_ns": 100
                            }
                        }
                    ]
                }
            }"#,
        ),
        written(
            "a server with durability of its own",
            &DbResponse::Status {
                status: OperatorStatus {
                    server_version: "1".to_owned(),
                    format_epoch: 2,
                    stamp_outcome: StatusStampOutcome::Created,
                    uptime_ms: 3,
                    role: StatusRole::Unknown,
                    node_id: None,
                    replication: vec![StatusReplication {
                        db: "app".to_owned(),
                        repo: "main".to_owned(),
                        gap_versions_merged: 1,
                        age: None,
                        receipt_age_ns: None,
                    }],
                    repositories: vec![StatusRepository {
                        db: "app".to_owned(),
                        repo: "main".to_owned(),
                        effective: durability,
                        stored: Some(DurabilityOverride {
                            wal_commit: Some(WalCommitTier::Synced),
                            ..DurabilityOverride::default()
                        }),
                        wal: StatusWal {
                            backend_mem: true,
                            watermark_w: 1,
                            recoverable_through: 1,
                            pending_versions: 0,
                            first_pending_version: None,
                            first_pending_age_ns: None,
                            sync_now_calls: 0,
                            sync_rounds: 0,
                            sync_coalesced: 0,
                            sync_errors: 0,
                            sync_duration_ns: 0,
                        },
                    }],
                },
            },
            r#"{
                "kind": "status",
                "status": {
                    "server_version": "1",
                    "format_epoch": 2,
                    "stamp_outcome": "created",
                    "uptime_ms": 3,
                    "role": "unknown",
                    "node_id": null,
                    "replication": [
                        {
                            "db": "app",
                            "repo": "main",
                            "gap_versions_merged": 1,
                            "age": null,
                            "receipt_age_ns": null
                        }
                    ],
                    "repositories": [
                        {
                            "db": "app",
                            "repo": "main",
                            "effective": {
                                "wal_commit": "synced",
                                "wal_retention_max_bytes": 4096,
                                "on_wal_retention_exceeded": "declare_gap",
                                "replication_serve": "durable",
                                "changelog_retention_max_age_secs": 60,
                                "changelog_retention_max_bytes": {"$u64": "18446744073709551615"}
                            },
                            "stored": {"wal_commit": "synced"},
                            "wal": {
                                "backend_mem": true,
                                "watermark_w": 1,
                                "recoverable_through": 1,
                                "pending_versions": 0,
                                "first_pending_version": null,
                                "first_pending_age_ns": null,
                                "sync_now_calls": 0,
                                "sync_rounds": 0,
                                "sync_coalesced": 0,
                                "sync_errors": 0,
                                "sync_duration_ns": 0
                            }
                        }
                    ]
                }
            }"#,
        ),
    ]
}

pub(super) fn activity() -> Vec<Answer> {
    let user = || "ann".to_owned();
    vec![
        shared(
            "dbresponse-activity-page-empty",
            r#"{
                "kind": "activity_page",
                "page": {"rows": []}
            }"#,
        ),
        shared(
            "dbresponse-activity-page-session-row",
            r#"{
                "kind": "activity_page",
                "page": {
                    "rows": [
                        {
                            "kind": "session",
                            "session_handle": 1,
                            "user": "a",
                            "transport": "t",
                            "created_at_ns": 2,
                            "idle_ns": 3,
                            "open_transactions": 4,
                            "open_cursors": 5
                        }
                    ]
                }
            }"#,
        ),
        shared(
            "dbresponse-activity-page-request-row",
            r#"{
                "kind": "activity_page",
                "page": {
                    "rows": [
                        {
                            "kind": "request",
                            "request_exec_id": 5,
                            "user": "a",
                            "db": "app",
                            "op_kind": "read",
                            "state": "waiting_lock",
                            "elapsed_ns": 9
                        }
                    ]
                }
            }"#,
        ),
        written(
            "a page of everything that runs",
            &DbResponse::ActivityPage {
                page: ActivityPage {
                    rows: vec![
                        ActivityRow::Request {
                            request_exec_id: RequestExecId(1),
                            session_handle: Some(2),
                            user: user(),
                            db: "app".to_owned(),
                            op_kind: "write".to_owned(),
                            state: ActivityRequestState::Running,
                            elapsed_ns: 3,
                        },
                        ActivityRow::Transaction {
                            tx_handle: 4,
                            session_handle: 2,
                            user: user(),
                            state: ActivityTxState::ExpiredPendingReap,
                            idle_ns: 5,
                        },
                        ActivityRow::Cursor {
                            cursor_id: 6,
                            session_handle: 2,
                            user: user(),
                            table: "users".to_owned(),
                            pinned_version: 7,
                            open_ns: 8,
                        },
                    ],
                    continuation: Some("next".to_owned()),
                },
            },
            r#"{
                "kind": "activity_page",
                "page": {
                    "rows": [
                        {
                            "kind": "request",
                            "request_exec_id": 1,
                            "session_handle": 2,
                            "user": "ann",
                            "db": "app",
                            "op_kind": "write",
                            "state": "running",
                            "elapsed_ns": 3
                        },
                        {
                            "kind": "transaction",
                            "tx_handle": 4,
                            "session_handle": 2,
                            "user": "ann",
                            "state": "expired_pending_reap",
                            "idle_ns": 5
                        },
                        {
                            "kind": "cursor",
                            "cursor_id": 6,
                            "session_handle": 2,
                            "user": "ann",
                            "table": "users",
                            "pinned_version": 7,
                            "open_ns": 8
                        }
                    ],
                    "continuation": "next"
                }
            }"#,
        ),
    ]
}
