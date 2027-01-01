//! Roots of a few members: receipts, sessions, refusals; and what the server
//! says of itself.

use shamir_query_types::admin::{CancelOutcome, ShapeStatsPage, ShapeStatsRow, ShapeStatsTotals};
use shamir_query_types::wire::DbResponse;

use super::answers::{shared, written};
use crate::tests::replies::support::Answer;

pub(super) fn shared_roots() -> Vec<Answer> {
    vec![
        shared("dbresponse-pong", r#"{"kind": "pong"}"#),
        shared(
            "dbresponse-shape-stats-reset",
            r#"{"kind": "shape_stats_reset"}"#,
        ),
        shared(
            "dbresponse-change-password-ok",
            r#"{"kind": "change_password_ok"}"#,
        ),
        shared(
            "dbresponse-error",
            r#"{
                "kind": "error",
                "code": "internal",
                "message": "Internal error",
                "outcome": "not_applied",
                "retryable": false,
                "fault": {"code": "internal"}
            }"#,
        ),
        shared(
            "dbresponse-as-of-visibility-timeout",
            r#"{
                "kind": "as_of_visibility_timeout",
                "fault": {"code": "internal"},
                "code": "internal",
                "message": "Internal error",
                "outcome": "not_applied",
                "retryable": false,
                "requested": 43,
                "visible_through": 40,
                "blocking_version": 41
            }"#,
        ),
        shared(
            "dbresponse-visibility-observed-visible",
            r#"{
                "kind": "visibility_observed",
                "version": 7,
                "visibility": {"state": "visible"}
            }"#,
        ),
        shared(
            "dbresponse-user-created",
            r#"{
                "kind": "user_created",
                "name": "alice",
                "user_id": {"$bin": "q80"}
            }"#,
        ),
        shared(
            "dbresponse-superuser-set",
            r#"{
                "kind": "superuser_set",
                "user": "bob",
                "on": true
            }"#,
        ),
        shared(
            "dbresponse-replicator-set",
            r#"{
                "kind": "replicator_set",
                "user": "carol",
                "on": false
            }"#,
        ),
        shared(
            "dbresponse-cancel-outcome",
            r#"{
                "kind": "cancel_outcome",
                "outcome": "not_cancellable"
            }"#,
        ),
        shared(
            "dbresponse-cursor-closed",
            r#"{
                "kind": "cursor_closed",
                "cursor_id": 5
            }"#,
        ),
        shared(
            "dbresponse-shape-stats-page",
            r#"{
                "kind": "shape_stats_page",
                "page": {
                    "rows": [],
                    "other": {"executions": 0, "total_nanos": 0, "errors": 0},
                    "tracked": 0,
                    "truncated": false
                }
            }"#,
        ),
        written(
            "a cancelled request",
            &DbResponse::CancelOutcome {
                outcome: CancelOutcome::Cancelled,
            },
            r#"{
                "kind": "cancel_outcome",
                "outcome": "cancelled"
            }"#,
        ),
        written(
            "shapes of queries",
            &DbResponse::ShapeStatsPage {
                page: ShapeStatsPage {
                    rows: vec![ShapeStatsRow {
                        shape_hex: "0f".repeat(16),
                        executions: 3,
                        total_nanos: 900,
                        errors: 1,
                    }],
                    other: ShapeStatsTotals {
                        executions: 1,
                        total_nanos: 2,
                        errors: 0,
                    },
                    tracked: 9,
                    truncated: true,
                },
            },
            r#"{
                "kind": "shape_stats_page",
                "page": {
                    "rows": [
                        {
                            "shape_hex": "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f",
                            "executions": 3,
                            "total_nanos": 900,
                            "errors": 1
                        }
                    ],
                    "other": {"executions": 1, "total_nanos": 2, "errors": 0},
                    "tracked": 9,
                    "truncated": true
                }
            }"#,
        ),
    ]
}

pub(super) fn sessions() -> Vec<Answer> {
    vec![
        shared(
            "dbresponse-sessions-ended",
            r#"{
                "kind": "sessions_ended",
                "count": 2,
                "user": null
            }"#,
        ),
        shared(
            "dbresponse-change-password-challenge",
            r#"{
                "kind": "change_password_challenge",
                "server_nonce_cp": {"$bin": "AQIDBA"},
                "salt": {"$bin": "qqo"},
                "kdf_memory_kb": 19456,
                "kdf_time": 2,
                "kdf_parallelism": 1,
                "kdf_argon2_version": 19
            }"#,
        ),
        shared(
            "dbresponse-auth-keys-listed",
            r#"{
                "kind": "auth_keys_listed",
                "keys": [
                    {
                        "kid": "k-1",
                        "algorithm": "ed25519",
                        "public_key": {"$bin": "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA"},
                        "fingerprint": "fp",
                        "label": "lab",
                        "created_at_ns": 1000,
                        "revoked_at_ns": null,
                        "credential_version": 4
                    },
                    {
                        "kid": "k-2",
                        "algorithm": "ed25519",
                        "public_key": {"$bin": "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA"},
                        "fingerprint": "fp",
                        "label": "lab",
                        "created_at_ns": 1000,
                        "revoked_at_ns": 9999,
                        "credential_version": 4
                    }
                ],
                "user": null
            }"#,
        ),
        shared(
            "dbresponse-auth-key-enrollment-challenge",
            r#"{
                "kind": "auth_key_enrollment_challenge",
                "challenge_id": "ch-1",
                "nonce": {"$bin": "BwgJ"},
                "expires_at_ns": 5000,
                "user": null
            }"#,
        ),
        shared(
            "dbresponse-auth-key-added",
            r#"{
                "kind": "auth_key_added",
                "key": {
                    "kid": "k-1",
                    "algorithm": "ed25519",
                    "public_key": {"$bin": "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA"},
                    "fingerprint": "fp",
                    "label": "lab",
                    "created_at_ns": 1000,
                    "revoked_at_ns": null,
                    "credential_version": 4
                },
                "user": null
            }"#,
        ),
        shared(
            "dbresponse-auth-key-revoked",
            r#"{
                "kind": "auth_key_revoked",
                "kid": "k-1",
                "user": null
            }"#,
        ),
        shared(
            "dbresponse-rest-session-opened",
            r#"{
                "kind": "rest_session_opened",
                "handle": {"$bin": "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA"},
                "generation": 2,
                "generation_nonce": {"$bin": "ISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0-P0A"},
                "certificate_sha256": {"$bin": "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVpbXF1eX2A"},
                "expires_at_ns": 5000,
                "query_version_min": 2,
                "query_version_max": 7
            }"#,
        ),
        shared(
            "dbresponse-rest-nonces-issued",
            r#"{
                "kind": "rest_nonces_issued",
                "nonces": {
                    "$bin": "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8wMTIzNDU2Nzg5Ojs8PT4_QA"
                },
                "ttl_ms": 30000
            }"#,
        ),
        written(
            "a rest session of a server that announces no versions",
            &DbResponse::RestSessionOpened {
                handle: vec![1, 2],
                generation: 1,
                generation_nonce: vec![3],
                certificate_sha256: Vec::new(),
                expires_at_ns: 1 << 60,
                query_version_min: None,
                query_version_max: None,
            },
            r#"{
                "kind": "rest_session_opened",
                "handle": {"$bin": "AQI"},
                "generation": 1,
                "generation_nonce": {"$bin": "Aw"},
                "certificate_sha256": {"$bin": ""},
                "expires_at_ns": {"$i64": "1152921504606846976"},
                "query_version_min": null,
                "query_version_max": null
            }"#,
        ),
    ]
}

/// The log, the audit log and the metrics. A member without a value is left out.
pub(super) fn observed() -> Vec<Answer> {
    vec![
        shared(
            "dbresponse-read-log-ring",
            r#"{
                "kind": "read_log",
                "records": [
                    {
                        "seq": 4097,
                        "time_ns": {"$i64": "1700000000000000001"},
                        "level": "warn",
                        "target": "shamir_server::boot",
                        "message": "listener refused port=8443",
                        "truncated": false
                    },
                    {
                        "seq": 4098,
                        "time_ns": {"$i64": "1700000000000000002"},
                        "level": "error",
                        "target": "shamir_server",
                        "message": "x...[truncated]",
                        "truncated": true
                    }
                ],
                "continuation": "AQID",
                "ring_id": {"$u64": "18446744073709551615"},
                "lost": 3,
                "restarted": true,
                "damaged_lines": 0,
                "too_long_lines": 0,
                "bytes_read": 0,
                "truncated": false
            }"#,
        ),
        shared(
            "dbresponse-read-log-file",
            r#"{
                "kind": "read_log",
                "records": [
                    {
                        "offset": 5000000000,
                        "time_ns": {"$i64": "1700000000000000003"},
                        "level": "info",
                        "target": "shamir_tx",
                        "message": "opened",
                        "truncated": false
                    }
                ],
                "lost": 0,
                "restarted": false,
                "damaged_lines": 1,
                "too_long_lines": 2,
                "bytes_read": 65537,
                "truncated": false
            }"#,
        ),
        shared(
            "dbresponse-read-log-rotated",
            r#"{
                "kind": "read_log",
                "records": [],
                "lost": 0,
                "restarted": false,
                "file_change": "rotated",
                "damaged_lines": 0,
                "too_long_lines": 0,
                "bytes_read": 0,
                "truncated": false
            }"#,
        ),
        shared(
            "dbresponse-read-audit",
            r#"{
                "kind": "read_audit",
                "records": [
                    {
                        "seq": 7,
                        "time_ns": {"$i64": "1700000000000000004"},
                        "event": "alter_repo",
                        "transport": "tcp",
                        "user": "alice",
                        "ip_subnet": "192.0.2.0/24",
                        "session_id_prefix": {"$bin": "AQIDBAUGBwg"},
                        "result": "ok",
                        "details": {"db": "app", "repo": "main"}
                    },
                    {
                        "seq": 6,
                        "time_ns": {"$i64": "1700000000000000000"},
                        "event": "restore",
                        "transport": "offline",
                        "user": "",
                        "ip_subnet": "",
                        "session_id_prefix": {"$bin": ""},
                        "result": "ok",
                        "details": null
                    }
                ],
                "continuation": "AQID",
                "damaged_lines": 1,
                "too_long_lines": 2,
                "damaged_files": ["audit.log"],
                "unreadable_files": ["audit.log.00000000000000000001"],
                "bytes_read": 4096
            }"#,
        ),
        shared(
            "dbresponse-server-metrics",
            r#"{
                "kind": "server_metrics",
                "samples": [
                    {
                        "name": "shamir_requests_total",
                        "labels": [
                            {"name": "op", "value": "read"},
                            {"name": "result", "value": "ok"}
                        ],
                        "kind": "counter",
                        "value": {"counter": 1099511627776}
                    },
                    {
                        "name": "shamir_wait_ms",
                        "labels": [],
                        "kind": "histogram",
                        "buckets": [{"upper_bound": 0.5, "count": 1}, {"count": 2}],
                        "sum": 1.25,
                        "count": 2
                    },
                    {
                        "name": "shamir_wait_summary",
                        "labels": [],
                        "kind": "summary",
                        "sum": 1.25,
                        "count": 2,
                        "quantiles": [
                            {"quantile": 0.5, "value": 0.25},
                            {"quantile": 0.99, "value": {"$f64": "1"}}
                        ]
                    },
                    {
                        "name": "shamir_wal_lag",
                        "labels": [],
                        "kind": "gauge",
                        "value": {"gauge": -0.5}
                    }
                ],
                "total": 9,
                "truncated": true
            }"#,
        ),
    ]
}
